// SPDX-License-Identifier: MIT OR Apache-2.0
//! Content-progress watchdog: bytes or SSE keepalives alone are not progress.

#[path = "support/stall.rs"]
mod support;

use std::io::{self, Read};
use std::time::{Duration, Instant};

use replen_base::replen_agent::{Agent, FakeClock, RetryPolicy, testing::NoWait};
use replen_base::replen_provider::{
    CompatibleProvider, Conversation, Error, HttpRequest, Response, Transport,
};
use support::{MODEL, answer, ledger, table, who};

type Fallible = Result<(), Box<dyn std::error::Error>>;

#[derive(Debug)]
struct StallingTransport {
    pieces: Vec<Vec<u8>>,
    delay: Duration,
    forever_keepalive: bool,
}

impl Transport for StallingTransport {
    fn send(&self, _request: HttpRequest) -> Result<Response, Error> {
        let reader = DelayedReader {
            pieces: self.pieces.clone(),
            delay: self.delay,
            forever_keepalive: self.forever_keepalive,
            started: Instant::now(),
        };
        Ok(Response::new(200, Vec::new(), Box::new(reader)))
    }
}

struct DelayedReader {
    pieces: Vec<Vec<u8>>,
    delay: Duration,
    forever_keepalive: bool,
    started: Instant,
}

impl Read for DelayedReader {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.forever_keepalive {
            std::thread::sleep(self.delay);
            let keepalive = b": keepalive\n\n";
            let count = keepalive.len().min(output.len());
            output[..count].copy_from_slice(&keepalive[..count]);
            return Ok(count);
        }
        let Some(piece) = self.pieces.first() else {
            return Ok(0);
        };
        if self.started.elapsed() < self.delay {
            std::thread::sleep(self.delay);
        }
        let count = piece.len().min(output.len());
        output[..count].copy_from_slice(&piece[..count]);
        if count == piece.len() {
            self.pieces.remove(0);
            self.started = Instant::now();
        } else {
            self.pieces[0] = piece[count..].to_vec();
        }
        Ok(count)
    }
}

fn agent<'a>(
    provider: &'a CompatibleProvider<StallingTransport>,
    ledger: &'a replen_base::replen_budget::Ledger,
    clock: &'a FakeClock,
    waiter: &'a NoWait,
    timeout: Duration,
) -> Result<Agent<'a>, Box<dyn std::error::Error>> {
    Ok(Agent::new(provider, ledger, clock, who()?, MODEL)
        .with_waiter(waiter)
        .with_retry(RetryPolicy::new(1)?)
        .with_content_timeout(Some(timeout)))
}

#[test]
fn keepalive_only_stream_times_out_by_content_progress() -> Fallible {
    let provider = CompatibleProvider::new(
        StallingTransport {
            pieces: Vec::new(),
            delay: Duration::from_millis(5),
            forever_keepalive: true,
        },
        "https://example/v1",
        table(),
    );
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();
    let agent = agent(
        &provider,
        &ledger,
        &clock,
        &waiter,
        Duration::from_millis(60),
    )?;
    let started = Instant::now();
    let mut conversation = Conversation::new();
    conversation.user("stall");
    let error = agent
        .run(&mut conversation)
        .err()
        .unwrap_or_else(|| panic!("{}", "keepalives without content must time out"));
    assert!(
        format!("{error:?}").contains("content progress timed out"),
        "the failure must name content progress: {error:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the watchdog must fire promptly"
    );
    Ok(())
}

#[test]
fn content_frames_reset_the_progress_watchdog() -> Fallible {
    let provider = CompatibleProvider::new(
        StallingTransport {
            pieces: vec![
                b": keepalive\n\n".to_vec(),
                b": keepalive\n\n".to_vec(),
                answer("progress").into_bytes(),
            ],
            delay: Duration::from_millis(20),
            forever_keepalive: false,
        },
        "https://example/v1",
        table(),
    );
    let ledger = ledger(4, 250_000)?;
    let clock = FakeClock::zero();
    let waiter = NoWait::new();
    let agent = agent(
        &provider,
        &ledger,
        &clock,
        &waiter,
        Duration::from_millis(80),
    )?;
    let mut conversation = Conversation::new();
    conversation.user("progress");
    let run = agent.run(&mut conversation)?;
    assert_eq!(run.text(), "progress");
    Ok(())
}
