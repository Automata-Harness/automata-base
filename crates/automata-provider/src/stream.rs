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

use crate::capability::Bounded;
use crate::completion::{Completion, Event};
use crate::error::Error;
use crate::protocol::Protocol;
use crate::sse::SseParser;
use crate::turn::TurnBuilder;
use crate::wire::{self, Decoded};

/// How many bytes are pulled from the transport per read.
const READ_SIZE: usize = 4_096;

/// One turn, as it arrives.
pub struct EventStream {
    protocol: Protocol,
    reader: Box<dyn Read + Send>,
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
        reader: Box<dyn Read + Send>,
        clamped: Option<Bounded>,
    ) -> Self {
        Self {
            protocol,
            reader,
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
    pub fn clamped(&self) -> Option<Bounded> {
        self.clamped
    }

    /// What has been assembled so far.
    ///
    /// Answers after the stream ended, and after a stream failed, which is the
    /// point: a turn that failed halfway was still billed for the tokens that
    /// arrived.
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
        if let Err(error) = self.pull() {
            self.ended = true;
            self.ready.push_back(Err(error));
        }
    }

    /// Read once, decode, and queue whatever came of it.
    fn pull(&mut self) -> Result<(), Error> {
        let mut buffer = [0_u8; READ_SIZE];
        let read = self.reader.read(&mut buffer).map_err(|error| {
            error
                .get_ref()
                .and_then(|inner| inner.downcast_ref::<automata_net::NetError>())
                .cloned()
                .map_or_else(
                    || Error::Transport {
                        message: error.to_string(),
                    },
                    Error::Net,
                )
        })?;
        let events = if read == 0 {
            self.parser.finish()?
        } else {
            self.parser.push(&buffer[..read])?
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
    fn absorb(&mut self, event: &crate::sse::SseEvent) -> Result<(), Error> {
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
    fn apply(&mut self, frames: Vec<crate::frame::Frame>) -> Result<(), Error> {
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
        let events = self.builder.finish(self.saw_done)?;
        self.ready.extend(events.into_iter().map(Ok));
        Ok(())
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
