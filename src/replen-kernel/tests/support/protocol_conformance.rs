// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `protocol_conformance` tests.

use replen_base::replen_kernel::protocol::{self, Event, ProtocolError, Request};
use replen_base::replen_kernel::{Deadline, Transport, TransportError};
use replen_base::replen_testkit::TempDir;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// The longest a test waits for the peer or the kernel to reach a condition.
///
/// A test that would otherwise hang fails instead. It is not a synchronisation
/// primitive: every wait is on a channel, and this only bounds it.
pub const TEST_TIMEOUT: Duration = Duration::from_secs(20);

/// A directory under the testkit root, removed when the fixture closes.
#[derive(Debug)]
pub struct Fixture {
    directory: TempDir,
}

impl Fixture {
    /// Create a fresh, uniquely named directory under the testkit root.
    ///
    /// The root is [`replen_base::replen_testkit::tempdir::root`]: `REPLEN_TEST_TMPDIR` when it is
    /// set, otherwise the host's temporary directory joined with `opencode`.
    /// Every test in this crate therefore moves with the override instead of
    /// landing at the hardcoded `/tmp/opencode` the fixture used to name.
    /// [`TempDir`] removes the directory when it drops and raises when it
    /// cannot, so a fixture cannot leak quietly.
    pub fn new(label: &str) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            directory: TempDir::new(label)?,
        })
    }

    /// The directory.
    #[must_use]
    pub fn path(&self) -> &Path {
        self.directory.path()
    }

    /// A path inside the fixture.
    #[must_use]
    pub fn join(&self, name: &str) -> PathBuf {
        self.directory.join(name)
    }

    /// Remove the directory now.
    ///
    /// [`TempDir`]'s drop is what removes it and what raises when the removal
    /// fails, so this always answers `Ok`; the `Result` is kept for the call
    /// sites that already ask it.
    pub fn close(self) -> io::Result<()> {
        drop(self);
        Ok(())
    }
}

/// A transport whose other end is the test.
pub struct ScriptedTransport {
    outbound: Mutex<Sender<String>>,
    inbound: Mutex<Receiver<Result<String, TransportError>>>,
}

impl Transport for ScriptedTransport {
    fn send(&self, frame: &str) -> Result<(), TransportError> {
        if frame.contains('\n') || frame.contains('\r') {
            return Err(TransportError::EmbeddedNewline);
        }
        self.outbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .send(frame.to_owned())
            .map_err(|_| TransportError::Closed)
    }

    fn recv(&self, deadline: Deadline) -> Result<String, TransportError> {
        let guard = self
            .inbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.recv_timeout(deadline.remaining()) {
            Ok(line) => line,
            Err(RecvTimeoutError::Timeout) => Err(TransportError::Timeout),
            Err(RecvTimeoutError::Disconnected) => Err(TransportError::Eof),
        }
    }
}

/// The test's end of a [`ScriptedTransport`].
pub struct Peer {
    outbound: Mutex<Receiver<String>>,
    inbound: Mutex<Option<Sender<Result<String, TransportError>>>>,
}

/// A pair: the transport the kernel speaks to, and the peer the test drives.
pub fn scripted() -> (Arc<ScriptedTransport>, Peer) {
    let (out_tx, out_rx) = std::sync::mpsc::channel();
    let (in_tx, in_rx) = std::sync::mpsc::channel();
    let transport = Arc::new(ScriptedTransport {
        outbound: Mutex::new(out_tx),
        inbound: Mutex::new(in_rx),
    });
    let peer = Peer {
        outbound: Mutex::new(out_rx),
        inbound: Mutex::new(Some(in_tx)),
    };
    (transport, peer)
}

impl Peer {
    /// The next request the kernel wrote, decoded.
    pub fn expect_request(&self) -> Result<Request, Box<dyn std::error::Error>> {
        let line = self.expect_line()?;
        Ok(protocol::decode_request(&line)?)
    }

    /// The next frame the kernel wrote, as text.
    pub fn expect_line(&self) -> Result<String, Box<dyn std::error::Error>> {
        let guard = self
            .outbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.recv_timeout(TEST_TIMEOUT) {
            Ok(line) => Ok(line),
            Err(error) => Err(Box::new(error)),
        }
    }

    /// Write one event to the kernel.
    pub fn send_event(&self, event: &Event) -> Result<(), ProtocolError> {
        let line = protocol::encode_event(event)?;
        self.send_raw(&line)
    }

    /// Write a frame the encoder would refuse, so a test can assert the
    /// decoder refuses it too.
    pub fn send_raw(&self, line: &str) -> Result<(), ProtocolError> {
        let guard = self
            .inbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(sender) = guard.as_ref() else {
            return Err(ProtocolError::Shape {
                frame: "peer",
                detail: "the peer is closed".to_owned(),
            });
        };
        let sent = sender.send(Ok(line.to_owned()));
        drop(guard);
        sent.map_err(|_| ProtocolError::Shape {
            frame: "peer",
            detail: "the kernel stopped reading".to_owned(),
        })
    }
}

/// The `ready` frame every scripted kernel sends first.
#[must_use]
pub fn ready_event() -> Event {
    Event::Ready(protocol::Ready {
        protocol: protocol::KERNEL_PROTOCOL,
        runtime: "0.1.0-stub".to_owned(),
        python: "3.14.0".to_owned(),
    })
}

/// The paths a `done` frame must carry, taken from the `execute` frame.
#[must_use]
pub fn file_report(path: &str, bytes: u64) -> protocol::FileReport {
    protocol::FileReport {
        path: path.to_owned(),
        bytes,
    }
}

/// The directory an `execute` frame's `stdout` path sits in.
#[must_use]
pub fn cell_dir_of(stdout: &str) -> PathBuf {
    Path::new(stdout)
        .parent()
        .map_or_else(|| PathBuf::from("."), Path::to_path_buf)
}
