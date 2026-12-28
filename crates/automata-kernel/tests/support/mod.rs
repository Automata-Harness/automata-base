//! Shared fixtures for this crate's integration tests.
//!
//! Two things live here, and both are the reason the tests are worth reading.
//!
//! - [`Fixture`] is a directory under the testkit root, never inside the
//!   checkout: a fixture under `target/` is still inside a git repository, and
//!   a test that asserts what happens with no repository would find the parent's
//!   `.git`. The root is `AUTOMATA_TEST_TMPDIR` when it is set, so every test in
//!   this crate moves with it; the old hardcoded `/tmp/opencode` did not.
//!   Cleanup raises rather than being swallowed - a silent `ignore_errors`
//!   cleanup left thousands of fixtures behind in the sibling project, and
//!   nobody heard about it because nothing was told. The removal runs even when
//!   the test is already unwinding: an early return in `Drop` left one
//!   directory for every failing run, which is the same leak with the clock
//!   set to "only when it is red".
//! - [`scripted`] is the conformance peer: a [`Transport`] whose other end is
//!   the test. It lets every frame shape be asserted against the real
//!   supervisor loop without a Python interpreter in the way, which is what
//!   makes "the documented shape" a test rather than a claim.

#![allow(dead_code)]

use std::io;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use automata_kernel::protocol::{self, Event, ProtocolError, Request};
use automata_kernel::{Deadline, Transport, TransportError};
use automata_testkit::TempDir;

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
    /// The root is [`automata_testkit::tempdir::root`]: `AUTOMATA_TEST_TMPDIR` when it is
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

    /// Whether the kernel wrote a frame the peer has not read.
    #[must_use]
    pub fn has_pending(&self) -> bool {
        let guard = self
            .outbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.try_recv().is_ok()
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

    /// Close the peer's write half, so the kernel sees end of stream.
    pub fn close(&self) {
        let mut guard = self
            .inbound
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.take();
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

/// The process group id of a live process, from field 5 of `/proc/<pid>/stat`.
///
/// `/proc` is the source the journal uses for an identity, so a test that asks
/// "is this process in that group" asks the same question the teardown answers.
#[must_use]
pub fn process_group_of(pid: u32) -> Option<u32> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The command name is parenthesised and may contain spaces, so the fields
    // after it are counted from the last `)`.
    let close = stat.rfind(')')?;
    stat.get(close + 1..)?
        .split_whitespace()
        .nth(2)?
        .parse()
        .ok()
}

/// Create a fifo, which `mkfifo` is coreutils for.
pub fn mkfifo(path: &Path) -> std::io::Result<()> {
    let status = std::process::Command::new("mkfifo").arg(path).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "mkfifo {} exited with {status}",
            path.display()
        )))
    }
}

/// Open a fifo for writing, returning when the other side has opened its end.
///
/// The `open` is what waits, so there is no poll: it returns the moment a reader
/// is there. The thread and the channel are only a bound, so a reader that never
/// arrives fails the test instead of hanging it.
pub fn open_fifo_for_write(path: &Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::OpenOptions::new().write(true).open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the other side never opened its end of the fifo")?;
    Ok(opened?)
}

/// Open a fifo for reading, returning when a writer has opened its end.
///
/// The same shape as [`open_fifo_for_write`] and for the same reason: the open
/// is the condition, and the thread is only the bound on it.
pub fn open_fifo_for_read(path: &Path) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::File::open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "no writer ever opened the fifo")?;
    Ok(opened?)
}
