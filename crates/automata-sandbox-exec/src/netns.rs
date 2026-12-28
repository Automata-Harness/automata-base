//! A network namespace with no route out of it, for
//! [`Network::Off`](crate::args::Network::Off).
//!
//! Landlock confines a filesystem allowlist and TCP ports, and from ABI 10 it can
//! also refuse UDP. The ruleset in `landlock.rs` deliberately does not ask for the
//! UDP rights in `off` mode, because the item this crate implements says what
//! `off` means - a network namespace with no route out of it - and a ruleset that
//! also answered `EACCES` would hide a missing namespace behind a denial that
//! looks identical from the inside. So this namespace is the only mechanism that
//! makes UDP unreachable, and `tests/escape.rs` asserts the errno that proves it
//! is there: `ENETUNREACH` from the namespace, never `EACCES` from a ruleset.
//!
//! # What the namespace's own loopback is worth
//!
//! Creating a user namespace makes the caller uid 0 inside it, so the confined
//! process can bring the network namespace's loopback device up. Saying `off`
//! means "not even the loopback" would be false. What `off` denies is a route
//! **out of the namespace**: the loopback reaches only processes in the same
//! namespace, which are the cell and its own children, and nothing on the host.
//!
//! # Why a user namespace first
//!
//! `unshare(CLONE_NEWNET)` needs `CAP_SYS_ADMIN` in the current user namespace,
//! and the harness runs unprivileged. `unshare(CLONE_NEWUSER)` gives the caller a
//! namespace of its own in which it *is* privileged, and `CLONE_NEWNET` then
//! succeeds inside it. The mapping has to be written immediately, or the process
//! is nobody with no capabilities and the second `unshare` fails.
//!
//! # Why a failure here is a refusal
//!
//! A host that forbids unprivileged user namespaces cannot honour `off`. The
//! alternative - run anyway with TCP denied by the ruleset and UDP wide open -
//! is a mode named "off" that lets a lookup through, and a name that lies is
//! worse than a start that fails. So this returns a [`Refusal`], the launcher
//! exits 2, and the kernel does not come up.
//!
//! The one thing that does *not* change is the file system: a user namespace
//! carries no filesystem view of its own. Landlock still does the filesystem,
//! and it is applied after this.

use std::os::raw::c_int;

use crate::error::Refusal;

/// A new user namespace, so the caller is privileged inside it.
const CLONE_NEWUSER: c_int = 0x1000_0000;
/// A new network namespace, which has a loopback device that starts down and no
/// route out of the namespace.
const CLONE_NEWNET: c_int = 0x4000_0000;

#[allow(unsafe_code)]
unsafe extern "C" {
    fn unshare(flags: c_int) -> c_int;
    fn getuid() -> u32;
    fn getgid() -> u32;
}

/// Put this process in a network namespace with no route out of it.
///
/// The namespace's loopback device is down at this point, but the process is
/// uid 0 in its user namespace and can bring it up. That loopback reaches only
/// the namespace; what `off` denies is a route to the host or to another
/// namespace.
///
/// # Errors
///
/// Refuses when the kernel forbids a user namespace, when the uid or gid map
/// cannot be written, and when the network namespace cannot be created. Each
/// refusal names the call that failed and says that `off` is what needed it.
#[allow(unsafe_code)]
pub fn isolate() -> Result<(), Refusal> {
    // Read before the user namespace exists: after the mapping the same call
    // answers 0, which is not the id the map has to name.
    // SAFETY: both calls take no arguments and read a per-process id.
    let (uid, gid) = unsafe { (getuid(), getgid()) };

    // SAFETY: `unshare` takes a flag word and changes this process's namespaces;
    // it reads no memory this process owns.
    if unsafe { unshare(CLONE_NEWUSER) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "network mode off needs a user namespace and unshare(CLONE_NEWUSER) failed \
             ({error}); without it there is no network namespace, so the mode cannot be \
             honoured and the process does not run"
        )));
    }

    write_map("/proc/self/setgroups", "deny")?;
    write_map("/proc/self/uid_map", &format!("0 {uid} 1"))?;
    write_map("/proc/self/gid_map", &format!("0 {gid} 1"))?;

    // SAFETY: as above, with a different flag. The user namespace exists and
    // this process is privileged inside it, which is what the call needs.
    if unsafe { unshare(CLONE_NEWNET) } != 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "network mode off needs a network namespace and unshare(CLONE_NEWNET) failed \
             ({error}); the mode cannot be honoured and the process does not run"
        )));
    }
    Ok(())
}

fn write_map(path: &str, value: &str) -> Result<(), Refusal> {
    std::fs::write(path, value).map_err(|error| {
        Refusal::landlock(format!(
            "network mode off needs a user namespace and {path} could not be written \
             ({error}); without the mapping the process is nobody and the network namespace \
             cannot be created"
        ))
    })
}
