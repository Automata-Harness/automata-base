//! A stream that ends inside a frame, and a provider that refuses.
//!
//! Both are the same defect seen from two ends: the wire said less than the
//! reader assumed it would. A truncated stream is a peer that closed mid-write,
//! so the bytes that arrived are a *prefix* of a frame and reading the frame
//! whole must fail with `UnexpectedEof` rather than yield a half-parsed object.
//! A refusal is a provider that answered with a status and no frames, and the
//! recovery is a retry at a time the provider named - which is why the retry
//! decision reads a [`FakeClock`] and never `SystemTime`.
//!
//! # Why the fault is a value here
//!
//! A 429 is not an accident of scheduling; it is a value the provider sends, and
//! the real adapters' handling of it is `replen-provider`'s test
//! (`a_rate_limit_is_refused_before_any_frame`). What this module supplies is the
//! *description* of the refusal the fixture carries and the retry arithmetic, so
//! a test can assert the delay exactly instead of asserting "eventually".
//!
//! # Why the truncation is a reader
//!
//! [`Truncated`] is not a mock that returns an error: it is the byte stream a
//! peer leaves when it dies mid-write, and the error the reader sees is
//! `read_exact`'s own `UnexpectedEof`. A reader that invented an error would let
//! a parser that tolerates short reads pass, which is the bug.

use std::io::{self, Read};

use crate::replen_testkit::clock::{FakeClock, Millis};
use crate::replen_testkit::faults::{Expected, Fault, FaultError, Fixture};

/// The delay a refusal without a `Retry-After` is retried after.
pub const DEFAULT_BACKOFF_MS: u64 = 500;

/// The bytes a stream delivered before the peer closed, and then end of file.
#[derive(Clone, Debug)]
pub struct Truncated<'a> {
    bytes: &'a [u8],
    position: usize,
    cut_at: usize,
}

impl<'a> Truncated<'a> {
    /// The first `cut_at` bytes of `bytes`, and then EOF.
    ///
    /// A `cut_at` past the end is the whole stream, which is the control a test
    /// needs: the same reader with nothing cut must read to the end.
    #[must_use]
    pub fn new(bytes: &'a [u8], cut_at: usize) -> Self {
        Self {
            bytes,
            position: 0,
            cut_at: cut_at.min(bytes.len()),
        }
    }

    /// Where the stream ends.
    #[must_use]
    pub const fn cut_at(&self) -> usize {
        self.cut_at
    }
}

impl Read for Truncated<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.position >= self.cut_at || out.is_empty() {
            return Ok(0);
        }
        let remaining = self.cut_at - self.position;
        let take = remaining.min(out.len());
        out[..take].copy_from_slice(&self.bytes[self.position..self.position + take]);
        self.position += take;
        Ok(take)
    }
}

/// A provider's refusal, as the response line carries it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProviderFault {
    /// The HTTP status.
    pub status: u16,
    /// The delay the provider named, when it named one.
    pub retry_after: Option<Millis>,
}

impl ProviderFault {
    /// Read a provider fault from its fixture.
    ///
    /// # Errors
    ///
    /// Returns the fixture's own error, and
    /// [`FaultError::MissingFile`] is not it: a fixture with no `status` is a
    /// fixture that cannot describe a refusal, and that is a `Malformed` read
    /// made here rather than a zero status invented.
    pub fn from_fixture(fault: Fault) -> Result<Self, FaultError> {
        let fixture = Fixture::load(fault)?;
        fixture.check(fault)?;
        let status = fixture.status.ok_or_else(|| FaultError::Malformed {
            path: crate::replen_testkit::faults::fixture_root().join(fault.label()),
            message: String::from("a provider fault must carry a status"),
        })?;
        Ok(Self {
            status,
            retry_after: fixture.retry_after_ms.map(Millis::from_millis),
        })
    }

    /// The reason phrase the status line carries.
    #[must_use]
    pub const fn reason(self) -> &'static str {
        match self.status {
            429 => "Too Many Requests",
            500 => "Internal Server Error",
            503 => "Service Unavailable",
            _ => "Error",
        }
    }

    /// The status line, as a response would spell it.
    #[must_use]
    pub fn status_line(self) -> String {
        format!("HTTP/1.1 {} {}", self.status, self.reason())
    }

    /// Whether a second attempt is the right answer.
    ///
    /// 429 and every 5xx are the server saying "not now"; a 4xx that is not 429
    /// is the server saying "not ever", and retrying it is the defect this
    /// predicate exists to refuse.
    #[must_use]
    pub const fn retryable(self) -> bool {
        self.status == 429 || self.status >= 500
    }

    /// The outcome the recovery path owes this fault.
    #[must_use]
    pub const fn expected(self) -> Expected {
        Expected::Retry
    }
}

/// What to do after an attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    /// Try again at this time.
    Retry {
        /// When the next attempt is due.
        at: Millis,
    },
    /// Stop: the refusal is not retryable, or the bound is reached.
    Stop,
}

/// A bounded retry: `max_attempts` attempts, each due at a time the clock says.
#[derive(Clone, Copy, Debug)]
pub struct RetryPolicy {
    /// How many attempts are allowed in total, the first one included.
    pub max_attempts: u32,
}

impl RetryPolicy {
    /// A policy that allows `max_attempts` attempts.
    #[must_use]
    pub const fn new(max_attempts: u32) -> Self {
        Self { max_attempts }
    }

    /// Decide what to do after attempt number `attempt`, counting from one.
    ///
    /// The clock is read exactly once, and only when a retry is due: a decision
    /// that stopped would otherwise consume a read and make a deterministic test
    /// count reads it did not make.
    #[must_use]
    pub fn decide(self, attempt: u32, fault: ProviderFault, clock: &FakeClock) -> Decision {
        if !fault.retryable() || attempt >= self.max_attempts {
            return Decision::Stop;
        }
        let delay = fault
            .retry_after
            .map_or(DEFAULT_BACKOFF_MS, Millis::as_millis);
        Decision::Retry {
            at: clock.now().saturating_add(delay),
        }
    }
}

/// One scripted reply to one attempt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reply {
    /// The provider refused.
    Refused(ProviderFault),
    /// The provider answered.
    Accepted {
        /// The text it answered with.
        text: String,
    },
}

/// The replies a test has scripted, served in order.
#[derive(Clone, Debug)]
pub struct Scripted {
    replies: Vec<Reply>,
    served: usize,
}

impl Scripted {
    /// A script that serves `replies` in order.
    #[must_use]
    pub const fn new(replies: Vec<Reply>) -> Self {
        Self { replies, served: 0 }
    }

    /// The next reply, or `None` when the script is spent.
    ///
    /// Named `serve` rather than `next` because this is not an iterator: a
    /// `Scripted` is consumed by a caller that decides what each reply means,
    /// and a `next` that shadows `Iterator::next` invites a `for` loop over a
    /// script that must be driven by the retry policy instead.
    pub fn serve(&mut self) -> Option<Reply> {
        let reply = self.replies.get(self.served).cloned();
        self.served += usize::from(reply.is_some());
        reply
    }

    /// How many replies have been served.
    #[must_use]
    pub const fn served(&self) -> usize {
        self.served
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_BACKOFF_MS, Decision, ProviderFault, Reply, RetryPolicy, Scripted, Truncated,
    };
    use crate::replen_testkit::clock::{FakeClock, Millis};
    use crate::replen_testkit::faults::{Expected, Fault, Fixture};
    use std::error::Error;
    use std::io::{ErrorKind, Read};

    type Fallible = Result<(), Box<dyn Error>>;

    /// The bytes of a fault's stream fixture.
    fn stream(fault: Fault) -> Result<(Fixture, Vec<u8>), Box<dyn Error>> {
        let fixture = Fixture::load(fault)?;
        let path = fixture.file(fixture.stream.as_ref())?;
        Ok((fixture, std::fs::read(path)?))
    }

    #[test]
    fn a_truncated_stream_reads_a_prefix_and_then_ends() -> Fallible {
        let (fixture, bytes) = stream(Fault::TruncatedStream)?;
        let cut = fixture
            .cut_at
            .ok_or("the fixture must say where the stream is cut")?;
        assert!(
            cut < bytes.len(),
            "the fixture must cut inside the stream, not at its end"
        );

        // The witness: what arrives is the prefix, byte for byte.
        let mut truncated = Truncated::new(&bytes, cut);
        let mut arrived = Vec::new();
        truncated.read_to_end(&mut arrived)?;
        assert_eq!(
            arrived.len(),
            cut,
            "the stream must deliver exactly the prefix it was cut at, not the whole frame"
        );
        assert_eq!(arrived, bytes[..cut], "the stream delivered a prefix");
        assert_eq!(truncated.cut_at(), cut);

        // The fault: reading the frame whole fails, and it fails with the
        // reader's own error rather than a value that looks parsed.
        let mut whole = vec![0_u8; bytes.len()];
        let error = Truncated::new(&bytes, cut).read_exact(&mut whole).err();
        assert_eq!(
            error.as_ref().map(std::io::Error::kind),
            Some(ErrorKind::UnexpectedEof),
            "a cut frame must be UnexpectedEof, got {error:?}"
        );

        // The recovery: the same reader over the whole stream reads to the end,
        // so the truncation was the stream's and not the reader's.
        let mut recovered = Vec::new();
        Truncated::new(&bytes, bytes.len()).read_to_end(&mut recovered)?;
        assert_eq!(recovered, bytes);
        Ok(())
    }

    #[test]
    fn a_429_names_its_delay_and_is_retried_at_it() -> Fallible {
        let fault = ProviderFault::from_fixture(Fault::ProviderRateLimited)?;
        assert_eq!(fault.status, 429);
        assert_eq!(fault.expected(), Expected::Retry);
        assert_eq!(fault.status_line(), "HTTP/1.1 429 Too Many Requests");
        let delay = fault
            .retry_after
            .ok_or("a 429 fixture names its Retry-After")?;
        assert_eq!(delay, Millis::from_millis(1000));

        let clock = FakeClock::at(Millis::EPOCH.as_millis());
        let policy = RetryPolicy::new(3);
        let mut script = Scripted::new(vec![
            Reply::Refused(fault),
            Reply::Accepted {
                text: String::from("the answer"),
            },
        ]);

        let mut attempts = 0_u32;
        let answer = loop {
            attempts += 1;
            match script.serve().ok_or("the script ran out of replies")? {
                Reply::Refused(refused) => match policy.decide(attempts, refused, &clock) {
                    Decision::Retry { at } => {
                        assert_eq!(
                            at,
                            Millis::EPOCH.saturating_add(delay.as_millis()),
                            "the retry is due exactly when the provider said"
                        );
                        clock.set(at.as_millis());
                    }
                    Decision::Stop => return Err("a 429 under the bound must be retried".into()),
                },
                Reply::Accepted { text } => break text,
            }
        };

        assert_eq!(attempts, 2, "one refusal, one retry, one answer");
        assert_eq!(answer, "the answer");
        assert_eq!(clock.reads(), 1, "a retry decision reads the clock once");
        Ok(())
    }

    #[test]
    fn a_500_is_retried_at_the_default_delay_and_then_stops() -> Fallible {
        let fault = ProviderFault::from_fixture(Fault::ProviderServerError)?;
        assert_eq!(fault.status, 500);
        assert_eq!(fault.retry_after, None, "a 500 fixture names no delay");

        let clock = FakeClock::at(Millis::EPOCH.as_millis());
        let policy = RetryPolicy::new(2);
        assert_eq!(
            policy.decide(1, fault, &clock),
            Decision::Retry {
                at: Millis::EPOCH.saturating_add(DEFAULT_BACKOFF_MS)
            },
            "an unnamed delay falls back to the default backoff"
        );
        // The bound is the clean stop: a server that keeps answering 500 is
        // never retried forever.
        assert_eq!(policy.decide(2, fault, &clock), Decision::Stop);
        assert_eq!(clock.reads(), 1, "a stop reads no clock");
        Ok(())
    }

    #[test]
    fn a_refusal_that_is_not_retryable_stops_before_reading_the_clock() {
        let clock = FakeClock::at(Millis::EPOCH.as_millis());
        let refusal = ProviderFault {
            status: 400,
            retry_after: None,
        };
        assert!(!refusal.retryable());
        assert_eq!(
            RetryPolicy::new(5).decide(1, refusal, &clock),
            Decision::Stop,
            "a 400 is the server saying never, not now"
        );
        assert_eq!(clock.reads(), 0);
        assert_eq!(refusal.status_line(), "HTTP/1.1 400 Error");
    }
}
