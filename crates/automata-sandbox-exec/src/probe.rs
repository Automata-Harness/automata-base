//! One operation, performed inside the ruleset, and what came of it.
//!
//! Landlock's own refusal is `EPERM` with no detail: the kernel does not say
//! which rule denied, because there is no "which". So the harness has to say it,
//! and it can only do that where it knows the path it asked for. A probe is that
//! place: the launcher performs the operation itself, after the ruleset is on and
//! before anything else runs, so the observation is made by the process that
//! built the ruleset and the sentence can name the path, the operation and every
//! grant the profile allowed.
//!
//! This is also how the escape tests are written. A probe is a direct system
//! call from the confined process: no shell parses `../`, no interpreter
//! normalises a symlink, and nothing between the test and the kernel decides
//! anything. A denial here is the ruleset's denial.
//!
//! # The limit, stated once
//!
//! `EACCES` from a probe is `EACCES` whether landlock or a file's mode produced
//! it, and the kernel does not distinguish them. That is why every fixture the
//! tests deny is world-readable: then the only possible refusal is the ruleset.
//! A probe on a file the caller cannot read anyway proves nothing, and the tests
//! say so by construction rather than by comment.

use std::net::{TcpStream, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::raw::{c_int, c_ulong};
use std::os::unix::net::UnixStream;
use std::process::Command;

use crate::args::Op;

/// `TIOCGWINSZ`, the window-size query. A driver ioctl, which is the kind of
/// call `FS_IOCTL_DEV` gates.
const TIOCGWINSZ: c_ulong = 0x5413;

#[allow(unsafe_code)]
unsafe extern "C" {
    fn ioctl(fd: c_int, request: c_ulong, ...) -> c_int;
}

/// What a probe observed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Outcome {
    /// The operation succeeded, so the ruleset allowed it.
    Allowed,
    /// The operation failed with a refusal the ruleset can produce.
    Denied,
    /// The operation failed with something that is neither: the path is not
    /// there, or the peer refused the connection. The ruleset allowed the
    /// attempt; something else answered it.
    Reachable,
}

impl Outcome {
    /// The outcome as the word a report uses.
    #[must_use]
    pub const fn word(self) -> &'static str {
        match self {
            Self::Allowed => "allowed",
            Self::Denied => "denied",
            Self::Reachable => "reached",
        }
    }
}

/// One observation: what was attempted, and what happened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Observation {
    /// What was attempted.
    pub op: Op,
    /// What it was attempted on, as written.
    pub target: String,
    /// What came of it.
    pub outcome: Outcome,
    /// The errno, when there was one.
    pub errno: Option<i32>,
    /// What the system said.
    pub detail: String,
}

impl Observation {
    /// The line the launcher prints.
    ///
    /// It names the path, because "permission denied" alone teaches nothing and
    /// gets retried. The grants follow, so a reader sees what the ruleset did
    /// allow rather than having to reconstruct it from the profile.
    #[must_use]
    pub fn line(&self, grants: &str) -> String {
        let errno = self
            .errno
            .map_or_else(String::new, |errno| format!(" ({})", errno_name(errno)));
        format!(
            "{} of {}{} {}: {}\ngrants: {}",
            self.op.noun(),
            self.target,
            errno,
            self.outcome.word(),
            self.detail,
            grants
        )
    }
}

/// Perform one operation and report it.
///
/// # Errors
///
/// Never: a failure is the observation. The one exception is a target that is
/// not a `HOST:PORT` for `connect`, which is a malformed probe rather than a
/// denial and is reported as [`Outcome::Reachable`] with the reason.
#[must_use]
pub fn observe(op: Op, target: &str) -> Observation {
    match op {
        Op::Read => from_io(op, target, std::fs::read(target).map(|_| ())),
        Op::List => from_io(op, target, std::fs::read_dir(target).map(|_| ())),
        Op::Write => from_io(
            op,
            target,
            std::fs::write(target, b"automata-sandbox-probe\n"),
        ),
        Op::Execute => from_io(
            op,
            target,
            Command::new(target).arg("--probe").output().map(|_| ()),
        ),
        Op::Connect => connect(target),
        Op::SendUdp => send_udp(target),
        Op::ConnectUnix => connect_unix(target),
        Op::Ioctl => ioctl_device(target),
    }
}

/// The window size a terminal answers `TIOCGWINSZ` with.
#[repr(C)]
#[derive(Default)]
struct Winsize {
    rows: u16,
    columns: u16,
    x_pixels: u16,
    y_pixels: u16,
}

/// Ask a device for its window size, and report what answered.
///
/// `FS_IOCTL_DEV` is a right the ruleset handles from ABI 5, and whether an
/// opened file may be used with `ioctl(2)` is decided at `open(2)` - so a ruleset
/// that handled the right and did not grant it would fail this at the open with
/// `EACCES`. The device answering `ENOTTY` is the proof that the grant carries
/// the right: the call reached the driver.
#[allow(unsafe_code)]
fn ioctl_device(target: &str) -> Observation {
    let observation = |outcome, errno, detail: String| Observation {
        op: Op::Ioctl,
        target: target.to_owned(),
        outcome,
        errno,
        detail,
    };
    let device = match std::fs::File::open(target) {
        Ok(device) => device,
        Err(error) => {
            let errno = error.raw_os_error();
            return observation(classify(errno), errno, error.to_string());
        }
    };
    let mut size = Winsize::default();
    // SAFETY: `device` is an open descriptor for the duration of the call, and
    // `size` is a live `repr(C)` struct of the four `u16` fields `TIOCGWINSZ`
    // writes.
    let raw = unsafe { ioctl(device.as_raw_fd(), TIOCGWINSZ, &raw mut size) };
    if raw == 0 {
        return observation(Outcome::Allowed, None, "the device answered".to_owned());
    }
    let error = std::io::Error::last_os_error();
    let errno = error.raw_os_error();
    observation(classify(errno), errno, error.to_string())
}

fn connect(target: &str) -> Observation {
    let observation = |outcome, errno, detail: String| Observation {
        op: Op::Connect,
        target: target.to_owned(),
        outcome,
        errno,
        detail,
    };
    let Some((host, port)) = target.rsplit_once(':') else {
        return observation(
            Outcome::Reachable,
            None,
            format!("`{target}` is not a HOST:PORT endpoint"),
        );
    };
    let Ok(port) = port.parse::<u16>() else {
        return observation(
            Outcome::Reachable,
            None,
            format!("`{port}` is not a port in `{target}`"),
        );
    };
    match TcpStream::connect((host.trim_start_matches('[').trim_end_matches(']'), port)) {
        Ok(_) => observation(Outcome::Allowed, None, "the connection was made".to_owned()),
        Err(error) => {
            let errno = error.raw_os_error();
            let outcome = classify(errno);
            observation(outcome, errno, error.to_string())
        }
    }
}

/// Send one datagram, and report what answered it.
///
/// This is the probe that tells the network namespace apart from the ruleset.
/// In `off` mode the UDP rights are deliberately left unhandled (see
/// `landlock.rs`), so a datagram can only be refused by the namespace, and the
/// errno says which answered: `ENETUNREACH` is the namespace, `EACCES` would be
/// a ruleset. A send that succeeds is the finding that matters - the packet left
/// the machine - so it is reported as `allowed` rather than folded into a denial
/// that would look the same.
fn send_udp(target: &str) -> Observation {
    let observation = |outcome, errno, detail: String| Observation {
        op: Op::SendUdp,
        target: target.to_owned(),
        outcome,
        errno,
        detail,
    };
    let Some((host, port)) = target.rsplit_once(':') else {
        return observation(
            Outcome::Reachable,
            None,
            format!("`{target}` is not a HOST:PORT endpoint"),
        );
    };
    let Ok(port) = port.parse::<u16>() else {
        return observation(
            Outcome::Reachable,
            None,
            format!("`{port}` is not a port in `{target}`"),
        );
    };
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let bind = if host.contains(':') {
        "[::]:0"
    } else {
        "0.0.0.0:0"
    };
    let socket = match UdpSocket::bind(bind) {
        Ok(socket) => socket,
        Err(error) => {
            let errno = error.raw_os_error();
            return observation(classify(errno), errno, error.to_string());
        }
    };
    match socket.send_to(b"automata-sandbox-probe\n", (host, port)) {
        Ok(_) => observation(Outcome::Allowed, None, "the datagram was sent".to_owned()),
        Err(error) => {
            let errno = error.raw_os_error();
            observation(classify(errno), errno, error.to_string())
        }
    }
}

/// Connect to a pathname unix socket, and report what answered it.
///
/// Landlock refuses this from ABI 9 when the ruleset handles
/// `FS_RESOLVE_UNIX`, which `off` mode does: the server socket belongs to a
/// process outside the domain, so the connection is a route to a daemon the cell
/// has no grant for. `EACCES` here is the ruleset and nothing else - the
/// fixture's socket is world-writable - and a connection that succeeds is
/// reported as `allowed`, because it is one.
fn connect_unix(target: &str) -> Observation {
    let observation = |outcome, errno, detail: String| Observation {
        op: Op::ConnectUnix,
        target: target.to_owned(),
        outcome,
        errno,
        detail,
    };
    match UnixStream::connect(target) {
        Ok(_) => observation(
            Outcome::Allowed,
            None,
            "the socket accepted the connection".to_owned(),
        ),
        Err(error) => {
            let errno = error.raw_os_error();
            observation(classify(errno), errno, error.to_string())
        }
    }
}

fn from_io(op: Op, target: &str, result: std::io::Result<()>) -> Observation {
    match result {
        Ok(()) => Observation {
            op,
            target: target.to_owned(),
            outcome: Outcome::Allowed,
            errno: None,
            detail: "the operation succeeded".to_owned(),
        },
        Err(error) => {
            let errno = error.raw_os_error();
            Observation {
                op,
                target: target.to_owned(),
                outcome: classify(errno),
                errno,
                detail: error.to_string(),
            }
        }
    }
}

/// Which errno means the ruleset refused, which means the ruleset let it
/// through, and which is the operating system answering a permitted attempt.
const fn classify(errno: Option<i32>) -> Outcome {
    match errno {
        // The two landlock produces: `EPERM` from `restrict_self`'s domain and
        // `EACCES` from the same check on a path. Then no route, no such host
        // and host unreachable: the network namespace has nothing to route
        // through, which is exactly what `off` means.
        Some(1 | 13 | 101 | 113) => Outcome::Denied,
        // A permitted attempt. `111` is the stack letting the connection
        // through with nothing listening; anything else failed for its own
        // reason.
        _ => Outcome::Reachable,
    }
}

/// The name of an errno, for a report that has to be readable.
fn errno_name(errno: i32) -> String {
    let name = match errno {
        1 => "EPERM",
        2 => "ENOENT",
        13 => "EACCES",
        17 => "EEXIST",
        20 => "ENOTDIR",
        21 => "EISDIR",
        25 => "ENOTTY",
        98 => "EADDRINUSE",
        99 => "EADDRNOTAVAIL",
        101 => "ENETUNREACH",
        110 => "ETIMEDOUT",
        111 => "ECONNREFUSED",
        113 => "EHOSTUNREACH",
        _ => return format!("errno {errno}"),
    };
    format!("{name} ({errno})")
}

#[cfg(test)]
mod tests {
    use super::{Outcome, classify};

    #[test]
    fn the_ruleset_errnos_are_denials() {
        assert_eq!(classify(Some(13)), Outcome::Denied);
        assert_eq!(classify(Some(1)), Outcome::Denied);
        assert_eq!(classify(Some(101)), Outcome::Denied);
    }

    #[test]
    fn a_missing_path_is_not_a_denial() {
        assert_eq!(classify(Some(2)), Outcome::Reachable);
    }

    #[test]
    fn a_refused_connection_is_not_a_denial() {
        // Nothing was listening: the ruleset let the attempt reach the stack,
        // and reporting that as a denial would be the harness lying in the
        // direction that looks safe and teaches nothing.
        assert_eq!(classify(Some(111)), Outcome::Reachable);
    }
}
