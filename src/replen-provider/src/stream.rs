//! The stream a caller iterates: events until the turn ends.
//!
//! [`EventStream`] is the only thing between the transport's bytes and the
//! caller, and it is a plain `Iterator`. There is no `async`, because the
//! workspace has no async runtime and adding one is a plan amendment: a
//! blocking `Read` is what a single-threaded daemon with one turn in flight
//! actually needs, and it is what makes every test in this crate synchronous,
//! and every test but the live transport's suite socket-free.
//!
//! # Errors are items, not panics
//!
//! A failure that happens after the stream started - a 500 inside the stream, a
//! payload that is not JSON, a call the provider claimed to close and did not -
//! is yielded as `Some(Err(..))`, after every event that arrived before it. The
//! caller keeps the text it was shown, [`EventStream::completion`] still answers
//! with what was assembled and billed, and the next call to `next` answers
//! `None`. A stream that panicked would lose the token count of a turn the
//! provider has already charged for.

use std::collections::VecDeque;
use std::io::Read;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use crate::replen_provider::capability::Bounded;
use crate::replen_provider::completion::{Completion, Event};
use crate::replen_provider::error::Error;
use crate::replen_provider::protocol::Protocol;
use crate::replen_provider::sse::SseParser;
use crate::replen_provider::turn::{StreamEnd, TurnBuilder};
use crate::replen_provider::wire::{self, Decoded};

/// How many bytes are pulled from the transport per read.
const READ_SIZE: usize = 4_096;

/// One turn, as it arrives.
pub struct EventStream {
    protocol: Protocol,
    requests: Option<Sender<()>>,
    worker_done: Option<Receiver<()>>,
    chunks: Receiver<std::io::Result<Vec<u8>>>,
    parser: SseParser,
    builder: TurnBuilder,
    ready: VecDeque<Result<Event, Error>>,
    saw_done: bool,
    ended: bool,
    clamped: Option<Bounded>,
}

impl EventStream {
    /// A stream over `reader`.
    pub(crate) fn new(
        protocol: Protocol,
        mut reader: Box<dyn Read + Send>,
        clamped: Option<Bounded>,
    ) -> Self {
        let (sender, chunks) = std::sync::mpsc::channel();
        let (requests, requested) = std::sync::mpsc::channel::<()>();
        let (done_sender, worker_done) = std::sync::mpsc::channel::<()>();
        let _ = std::thread::Builder::new()
            .name(String::from("replen-provider-sse-reader"))
            .spawn(move || {
                let mut buffer = [0_u8; READ_SIZE];
                while requested.recv().is_ok() {
                    match reader.read(&mut buffer) {
                        Ok(0) => {
                            let _ = sender.send(Ok(Vec::new()));
                            break;
                        }
                        Ok(count) => {
                            if sender.send(Ok(buffer[..count].to_vec())).is_err() {
                                break;
                            }
                        }
                        Err(error) => {
                            let _ = sender.send(Err(error));
                            break;
                        }
                    }
                }
                drop(reader);
                let _ = done_sender.send(());
            });
        Self {
            protocol,
            requests: Some(requests),
            worker_done: Some(worker_done),
            chunks,
            parser: SseParser::new(),
            builder: TurnBuilder::new(),
            ready: VecDeque::new(),
            saw_done: false,
            ended: false,
            clamped,
        }
    }

    /// The output limit the adapter had to lower, when the request asked for
    /// more than the model will produce.
    ///
    /// The request body carries the lowered value; this is the report that goes
    /// with it, so a caller learns the bound instead of meeting a silent cut.
    /// `None` means the requested limit was honoured, or the request named none.
    #[must_use]
    pub const fn clamped(&self) -> Option<Bounded> {
        self.clamped
    }

    /// What has been assembled so far.
    ///
    /// Answers after the stream ended, and after a stream failed, which is the
    /// point: a turn that failed halfway was still billed for the tokens that
    /// arrived.
    #[must_use]
    pub fn completion(&self) -> Completion {
        self.builder.completion()
    }

    /// Drain the stream and answer with the finished turn.
    ///
    /// Deliberately not called `collect`: `Iterator::collect` takes `self` by
    /// value and would win method resolution, so a caller would silently get
    /// the trait's meaning instead of this one.
    ///
    /// # Errors
    ///
    /// Whatever the stream reported. The partial turn is still available from
    /// [`EventStream::completion`] afterwards.
    pub fn complete(&mut self) -> Result<Completion, Error> {
        for item in self.by_ref() {
            item?;
        }
        Ok(self.completion())
    }

    /// Pull one read from the transport and turn it into events.
    fn fill(&mut self) {
        if let Err(error) = self.pull(None) {
            self.ended = true;
            self.ready.push_back(Err(error));
        }
    }

    fn chunk_error(error: &std::io::Error) -> Error {
        error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<crate::replen_net::NetError>())
            .cloned()
            .map_or_else(
                || Error::Transport {
                    message: error.to_string(),
                },
                Error::Net,
            )
    }

    /// Read once, decode, and queue whatever came of it. With a deadline, a
    /// stream that sends only keepalives or empty deltas times out because no
    /// decoded event ever resets the content-progress clock.
    fn pull(&mut self, timeout: Option<Duration>) -> Result<(), Error> {
        self.requests
            .as_ref()
            .ok_or_else(|| Error::Transport {
                message: String::from("the provider stream reader stopped"),
            })?
            .send(())
            .map_err(|_| Error::Transport {
                message: String::from("the provider stream reader stopped"),
            })?;
        let received = match timeout {
            Some(timeout) => match self.chunks.recv_timeout(timeout) {
                Ok(received) => received,
                Err(RecvTimeoutError::Timeout) => {
                    return Err(Error::Transport {
                        message: format!(
                            "content progress timed out after {} ms with no model frame",
                            timeout.as_millis()
                        ),
                    });
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(Error::Transport {
                        message: String::from("the provider stream reader stopped"),
                    });
                }
            },
            None => self.chunks.recv().map_err(|_| Error::Transport {
                message: String::from("the provider stream reader stopped"),
            })?,
        };
        let chunk = received.map_err(|error| Self::chunk_error(&error))?;
        let read = chunk.len();
        let events = if read == 0 {
            self.parser.finish()?
        } else {
            self.parser.push(&chunk)?
        };
        for event in events {
            self.absorb(&event)?;
            if self.ended {
                return Ok(());
            }
        }
        if read == 0 {
            self.end_turn()?;
        }
        Ok(())
    }

    /// Apply one stream event.
    fn absorb(&mut self, event: &crate::replen_provider::sse::SseEvent) -> Result<(), Error> {
        match wire::decode(self.protocol, event)? {
            Decoded::Ignored => Ok(()),
            Decoded::Frames(frames) => self.apply(frames),
            Decoded::Done(frames) => {
                self.apply(frames)?;
                self.saw_done = true;
                self.end_turn()
            }
        }
    }

    /// Apply the frames one event decoded into.
    fn apply(&mut self, frames: Vec<crate::replen_provider::frame::Frame>) -> Result<(), Error> {
        for frame in frames {
            match self.builder.apply(frame) {
                Ok(events) => self.ready.extend(events.into_iter().map(Ok)),
                Err(error) => {
                    self.builder.mark_truncated();
                    return Err(error);
                }
            }
        }
        Ok(())
    }

    /// Close the turn, once.
    fn end_turn(&mut self) -> Result<(), Error> {
        if self.ended {
            return Ok(());
        }
        self.ended = true;
        let end = if self.saw_done {
            StreamEnd::SawDone
        } else {
            StreamEnd::Stopped
        };
        let events = self.builder.finish(end)?;
        self.ready.extend(events.into_iter().map(Ok));
        Ok(())
    }
}

impl Drop for EventStream {
    fn drop(&mut self) {
        self.requests.take();
        if let Some(done) = self.worker_done.take() {
            let _ = done.recv();
        }
    }
}

impl EventStream {
    /// Pull the next decoded event, failing when no content event arrives
    /// within `timeout`, even if the socket keeps delivering bytes such as SSE
    /// keepalive comments. This is the progress watchdog, separate from the
    /// transport's per-read idle deadline.
    pub fn next_with_timeout(&mut self, timeout: Duration) -> Option<Result<Event, Error>> {
        let deadline = Instant::now() + timeout;
        loop {
            if let Some(item) = self.ready.pop_front() {
                return Some(item);
            }
            if self.ended {
                return None;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                self.ended = true;
                return Some(Err(Error::Transport {
                    message: format!(
                        "content progress timed out after {} ms with no model frame",
                        timeout.as_millis()
                    ),
                }));
            }
            match self.pull(Some(remaining)) {
                Ok(()) => {}
                Err(error) => {
                    self.ended = true;
                    self.ready.push_back(Err(error));
                }
            }
        }
    }
}

impl Iterator for EventStream {
    type Item = Result<Event, Error>;

    fn next(&mut self) -> Option<Self::Item> {
        loop {
            if let Some(item) = self.ready.pop_front() {
                return Some(item);
            }
            if self.ended {
                return None;
            }
            self.fill();
        }
    }
}
