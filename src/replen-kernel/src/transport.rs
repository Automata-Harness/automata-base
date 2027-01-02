//! The byte channel a kernel speaks over: a line in, a line out.
//!
//! A [`Transport`] is the seam between the supervisor and the process it
//! supervises, and it exists for two reasons. The first is testability: the
//! conformance suite drives the supervisor against a scripted peer, so every
//! frame shape is asserted without a Python interpreter in the loop, and the
//! process-level tests drive the same code against a real child. The second is
//! that the frame rules live in one place. [`read_frame`] is the only reader,
//! so the cap on a frame is enforced for every transport rather than for the
//! one that remembered.
//!
//! # Bounded, and blocking
//!
//! [`read_frame`] accumulates from the buffered source and refuses past
//! [`MAX_FRAME_BYTES`], so a runtime that never sends a newline costs one frame
//! and then a typed refusal rather than an allocation that grows until the
//! kernel is killed by the system. [`Transport::recv`] takes a [`Deadline`] and
//! blocks on a real condition - a channel fed by the reader thread - so there
//! is no sleep and no polling anywhere in this file.
//!
//! [`MAX_FRAME_BYTES`]: crate::replen_kernel::protocol::MAX_FRAME_BYTES

use std::io::{BufRead, BufReader, Write};
use std::process::{ChildStdin, ChildStdout};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::JoinHandle;

use crate::replen_kernel::deadline::Deadline;
use crate::replen_kernel::protocol::MAX_FRAME_BYTES;

/// The bytes a supervisor needs from a runtime, and nothing else.
///
/// `&self` rather than `&mut self` on purpose: an interrupt is written from a
/// different thread than the cell it interrupts, so the write half has to be
/// callable without exclusive access to the kernel.
pub trait Transport: Send + Sync {
    /// Write one frame, adding the terminating newline.
    ///
    /// # Errors
    ///
    /// Returns [`TransportError::EmbeddedNewline`] when `frame` contains a
    /// literal newline or carriage return, [`TransportError::Closed`] when the
    /// write half has been released, and [`TransportError::Io`] when the write
    /// or the flush fails.
    fn send(&self, frame: &str) -> Result<(), TransportError>;

    /// Read one frame, waiting no later than `deadline`.
    ///
    /// # Errors
    ///
    /// Returns [`TransportError::Timeout`] when the deadline passes with no
    /// frame, [`TransportError::Eof`] when the runtime has closed its stream,
    /// and whatever error ended the reader: a frame past the cap, a truncated
    /// stream, bytes that are not UTF-8, or a failed read.
    fn recv(&self, deadline: Deadline) -> Result<String, TransportError>;

    /// Release the reader. Idempotent, and safe to call after an error.
    fn close(&self) {}
}

/// Why a frame could not be written or read.
#[derive(Debug)]
pub enum TransportError {
    /// The runtime closed its stream.
    Eof,
    /// The deadline passed with no frame.
    Timeout,
    /// The frame exceeded [`MAX_FRAME_BYTES`].
    ///
    /// [`MAX_FRAME_BYTES`]: crate::replen_kernel::protocol::MAX_FRAME_BYTES
    FrameTooLarge {
        /// The bytes read before the refusal.
        bytes: usize,
        /// The cap.
        cap: usize,
    },
    /// The stream ended without a newline.
    Truncated {
        /// The bytes that arrived.
        bytes: usize,
    },
    /// The bytes are not UTF-8.
    NotUtf8,
    /// The write half is already closed.
    Closed,
    /// The write half refused a frame containing a newline.
    EmbeddedNewline,
    /// The operating system refused a read or a write.
    Io {
        /// Which direction failed.
        what: &'static str,
        /// What the system said.
        source: std::io::Error,
    },
}

impl std::fmt::Display for TransportError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Eof => f.write_str("the runtime closed its stream"),
            Self::Timeout => f.write_str("the deadline passed with no frame"),
            Self::FrameTooLarge { bytes, cap } => {
                write!(
                    f,
                    "a frame of at least {bytes} bytes is past the {cap}-byte cap"
                )
            }
            Self::Truncated { bytes } => {
                write!(f, "the stream ended after {bytes} bytes with no newline")
            }
            Self::NotUtf8 => f.write_str("a frame is not UTF-8"),
            Self::Closed => f.write_str("the write half is already closed"),
            Self::EmbeddedNewline => f.write_str("a frame must not contain a literal newline"),
            Self::Io { what, source } => write!(f, "{what} failed: {source}"),
        }
    }
}

impl std::error::Error for TransportError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

/// Read one newline-terminated frame, refusing past `cap` bytes.
///
/// The one reader for every transport, so the cap is a property of the
/// protocol rather than of an implementation.
///
/// # Errors
///
/// Returns [`TransportError::Eof`] when the stream ends before any byte,
/// [`TransportError::Truncated`] when it ends without a newline after some
/// bytes, [`TransportError::FrameTooLarge`] when the frame would pass `cap`,
/// [`TransportError::NotUtf8`] when the bytes are not UTF-8, and
/// [`TransportError::Io`] when the read fails.
pub fn read_frame<R: BufRead>(reader: &mut R, cap: usize) -> Result<String, TransportError> {
    let mut out: Vec<u8> = Vec::new();
    loop {
        let available = reader.fill_buf().map_err(|source| TransportError::Io {
            what: "read",
            source,
        })?;
        if available.is_empty() {
            return if out.is_empty() {
                Err(TransportError::Eof)
            } else {
                Err(TransportError::Truncated { bytes: out.len() })
            };
        }
        if let Some(newline) = available.iter().position(|byte| *byte == b'\n') {
            if out.len() + newline > cap {
                return Err(TransportError::FrameTooLarge {
                    bytes: out.len() + newline,
                    cap,
                });
            }
            out.extend_from_slice(&available[..newline]);
            reader.consume(newline + 1);
            return String::from_utf8(out).map_err(|_| TransportError::NotUtf8);
        }
        if out.len() + available.len() > cap {
            return Err(TransportError::FrameTooLarge {
                bytes: out.len() + available.len(),
                cap,
            });
        }
        out.extend_from_slice(available);
        let consumed = available.len();
        reader.consume(consumed);
    }
}

/// A transport over a child process's pipes.
///
/// The read half runs on its own thread because `std` gives no way to read a
/// pipe with a timeout: the thread blocks on the pipe, the supervisor blocks on
/// the channel with a [`Deadline`], and a frame is delivered as soon as the
/// runtime writes one.
pub struct PipeTransport {
    stdin: Mutex<Option<ChildStdin>>,
    lines: Mutex<Receiver<Result<String, TransportError>>>,
    reader: Mutex<Option<JoinHandle<()>>>,
}

impl PipeTransport {
    /// Take the child's two pipes and start the reader.
    #[must_use]
    pub fn new(stdin: ChildStdin, stdout: ChildStdout) -> Self {
        let (sender, lines) = std::sync::mpsc::channel();
        let reader = std::thread::Builder::new()
            .name("replen-kernel-reader".to_owned())
            .spawn(move || reader_loop(stdout, &sender));
        Self {
            stdin: Mutex::new(Some(stdin)),
            lines: Mutex::new(lines),
            reader: Mutex::new(reader.ok()),
        }
    }
}

fn reader_loop(stdout: ChildStdout, sender: &Sender<Result<String, TransportError>>) {
    let mut reader = BufReader::new(stdout);
    loop {
        match read_frame(&mut reader, MAX_FRAME_BYTES) {
            Ok(frame) => {
                if sender.send(Ok(frame)).is_err() {
                    return;
                }
            }
            Err(error) => {
                // The terminal result stays in the channel so every later read
                // reports the same reason instead of blocking on a dead pipe.
                let _ = sender.send(Err(error));
                return;
            }
        }
    }
}

impl Transport for PipeTransport {
    fn send(&self, frame: &str) -> Result<(), TransportError> {
        if frame.contains('\n') || frame.contains('\r') {
            return Err(TransportError::EmbeddedNewline);
        }
        let mut guard = self.stdin.lock().unwrap_or_else(PoisonError::into_inner);
        let written = match guard.as_mut() {
            Some(stdin) => stdin
                .write_all(frame.as_bytes())
                .and_then(|()| stdin.write_all(b"\n"))
                .and_then(|()| stdin.flush()),
            None => return Err(TransportError::Closed),
        };
        drop(guard);
        written.map_err(|source| TransportError::Io {
            what: "write",
            source,
        })
    }

    fn recv(&self, deadline: Deadline) -> Result<String, TransportError> {
        let guard = self.lines.lock().unwrap_or_else(PoisonError::into_inner);
        if deadline.is_unbounded() {
            let line = guard.recv().map_err(|_| TransportError::Eof)?;
            return line;
        }
        match guard.recv_timeout(deadline.remaining()) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => Err(TransportError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(TransportError::Eof),
        }
    }

    fn close(&self) {
        let mut guard = self.stdin.lock().unwrap_or_else(PoisonError::into_inner);
        guard.take();
        drop(guard);
        let mut reader = self.reader.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(handle) = reader.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn frame_of(bytes: &[u8]) -> Result<String, TransportError> {
        let mut reader = Cursor::new(bytes.to_vec());
        read_frame(&mut reader, MAX_FRAME_BYTES)
    }

    #[test]
    fn a_line_is_one_frame() -> Result<(), TransportError> {
        assert_eq!(frame_of(b"{\"a\":1}\n{\"a\":2}\n")?, "{\"a\":1}");
        Ok(())
    }

    #[test]
    fn an_empty_line_is_an_empty_frame() -> Result<(), TransportError> {
        assert_eq!(frame_of(b"\n")?, "");
        Ok(())
    }

    #[test]
    fn eof_without_a_frame_is_eof() {
        assert!(matches!(frame_of(b""), Err(TransportError::Eof)));
    }

    #[test]
    fn eof_after_bytes_without_a_newline_is_truncated() {
        assert!(matches!(
            frame_of(b"{\"a\""),
            Err(TransportError::Truncated { bytes: 4 })
        ));
    }

    #[test]
    fn a_frame_past_the_cap_is_refused_before_it_is_read() {
        let mut reader = Cursor::new(vec![b'x'; 32]);
        assert!(matches!(
            read_frame(&mut reader, 8),
            Err(TransportError::FrameTooLarge { cap: 8, .. })
        ));
    }

    #[test]
    fn a_frame_that_is_not_utf8_is_refused() {
        assert!(matches!(frame_of(b"\xff\n"), Err(TransportError::NotUtf8)));
    }
}
