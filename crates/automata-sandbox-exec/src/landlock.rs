//! The landlock ruleset: the syscalls, and the only `unsafe` in the tree.
//!
//! This file is why `automata-sandbox-exec` is the one crate that does not inherit
//! the workspace's `unsafe_code = "forbid"`. It declares `deny` itself, and
//! `scripts/gates/offline.sh` asserts that the count of such crates is exactly
//! one and that no `unsafe` appears anywhere else. The exemption is not a
//! convenience: applying a ruleset is `landlock_create_ruleset`,
//! `landlock_add_rule` and `landlock_restrict_self`, three system calls with no
//! safe wrapper in `std`.
//!
//! # Why raw system calls and not a crate
//!
//! This crate has no runtime dependencies, which is a property worth keeping: it
//! is the process that decides what the runtime may touch, and
//! a launcher that linked a library to build the boundary would be trusting that
//! library with the boundary. Three `syscall(2)` numbers and one `prctl(2)` are
//! cheaper to review than a dependency graph.
//!
//! # How the exemption is spent
//!
//! The crate declares `unsafe_code = "deny"`, not `allow`, and every item that
//! needs the exemption carries `#[allow(unsafe_code)]` on itself. That is the
//! point of `deny` over `forbid` in the manifest: the lint stays on for the rest
//! of the file, so a fourth system call added later has to be marked, and the
//! reviewer sees the list by grepping for one attribute. `forbid` would make the
//! exemption unusable; `allow` would make it a property of the crate.

//!
//! # The ruleset, and what it is worth
//!
//! Landlock is an unprivileged, inherited, non-escapable *allowlist*: after
//! `restrict_self`, every filesystem right the ruleset handles is denied unless
//! a rule allows it, and the same holds for every process the sandboxed one
//! forks or execs. It confines a filesystem allowlist, TCP and (from ABI 10) UDP
//! ports, and from ABI 9 the resolution of pathname unix sockets. It does not
//! mediate the *contents* of a connection, and it says nothing about what a
//! process may do with a file it was already given a descriptor for.
//! `docs/permissions.md` says the same thing and adds the sentence that matters:
//! if the blast radius of a run is unknown, run it in a container.
//!
//! # Rights, by the ABI that introduced them
//!
//! A ruleset may only handle a right the running kernel knows, so the masks are
//! cut down to the ABI. Asking for a right from a newer ABI is `EINVAL`, which
//! would be a refusal for a reason nobody can act on; asking for *fewer* rights
//! than the kernel offers is a hole. So the table handles every right
//! `linux/landlock.h` declares for the running ABI, and it says by name which
//! ones it does not:
//!
//! - `FS_EXECUTE` ... `FS_MAKE_SYM` (ABI 1), `FS_REFER` (ABI 2),
//!   `FS_TRUNCATE` (ABI 3), `FS_IOCTL_DEV` (ABI 5): handled for every ABI that
//!   has them. `FS_IOCTL_DEV` is a file right and rides on the write grant,
//!   which is the access the four device grants use; on a regular file the
//!   ioctl commands that matter are exempt from the right anyway.
//! - `FS_RESOLVE_UNIX` (ABI 9): handled in `off` mode only; no general grant
//!   allows it, and only an explicit read-write grant on an actual socket file
//!   (the scoped terminal RPC socket) adds it for that one endpoint.
//!   That is what makes a pathname unix socket outside every grant unreachable -
//!   without it a cell could `connect(2)` the daemon's own socket, or a
//!   container runtime's, and be talking to a privileged process. `proxy` and
//!   `on` do not handle it, because those modes keep the machine's own IPC.
//! - `NET_BIND_TCP` and `NET_CONNECT_TCP` (ABI 4): handled in `off` and `proxy`.
//! - `NET_BIND_UDP` and `NET_CONNECT_SEND_UDP` (ABI 10): handled in `proxy`
//!   mode, where they deny UDP outright, and deliberately **not** handled in
//!   `off` mode. In `off` the network namespace is what makes UDP unreachable
//!   outside the namespace, and a ruleset that also answered `EACCES` would hide
//!   a missing namespace behind a denial that looks identical from the inside.
//!   `tests/escape.rs` tells the two apart by errno - `ENETUNREACH` is the
//!   namespace, `EACCES` is the ruleset - and that is the only proof this build
//!   has that the namespace exists at all.
//! - `LANDLOCK_SCOPE_ABSTRACT_UNIX_SOCKET` and `LANDLOCK_SCOPE_SIGNAL` (ABI 6):
//!   handled wherever the ABI has them.
//!
//! The table stops at the highest right this tree's `linux/landlock.h` declares.
//! A right a later ABI adds is not handled, and nothing here can know about it;
//! `--explain` prints the ABI so a reader can tell when to look.

use std::ffi::CString;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::raw::{c_char, c_int, c_long, c_uint, c_void};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::FileTypeExt as _;
use std::path::Path;

use crate::args::{Access, Network, Rule};
use crate::error::Refusal;

// ------------------------------------------------------------------ syscalls

/// `landlock_create_ruleset(2)`. One number on every architecture: landlock was
/// added after the syscall tables were unified.
const SYS_LANDLOCK_CREATE_RULESET: c_long = 444;
/// `landlock_add_rule(2)`.
const SYS_LANDLOCK_ADD_RULE: c_long = 445;
/// `landlock_restrict_self(2)`.
const SYS_LANDLOCK_RESTRICT_SELF: c_long = 446;

/// `prctl(PR_SET_NO_NEW_PRIVS)`, which `restrict_self` requires.
const PR_SET_NO_NEW_PRIVS: c_int = 38;

/// Ask `landlock_create_ruleset` for the ABI instead of a ruleset.
const LANDLOCK_CREATE_RULESET_VERSION: c_uint = 1 << 0;

/// A path-beneath rule.
const LANDLOCK_RULE_PATH_BENEATH: c_int = 1;
/// A TCP-port rule.
const LANDLOCK_RULE_NET_PORT: c_int = 2;

/// `O_PATH`: a descriptor for the inode, with no access check of its own.
const O_PATH: c_int = 0o10_000_000;
/// `O_CLOEXEC`.
const O_CLOEXEC: c_int = 0o2_000_000;

#[allow(unsafe_code)]
unsafe extern "C" {
    fn syscall(number: c_long, ...) -> c_long;
    fn prctl(option: c_int, ...) -> c_int;
    fn open(path: *const c_char, flags: c_int, ...) -> c_int;
}

// ------------------------------------------------------------- access rights

const FS_EXECUTE: u64 = 1 << 0;
const FS_WRITE_FILE: u64 = 1 << 1;
const FS_READ_FILE: u64 = 1 << 2;
const FS_READ_DIR: u64 = 1 << 3;
const FS_REMOVE_DIR: u64 = 1 << 4;
const FS_REMOVE_FILE: u64 = 1 << 5;
const FS_MAKE_CHAR: u64 = 1 << 6;
const FS_MAKE_DIR: u64 = 1 << 7;
const FS_MAKE_REG: u64 = 1 << 8;
const FS_MAKE_SOCK: u64 = 1 << 9;
const FS_MAKE_FIFO: u64 = 1 << 10;
const FS_MAKE_BLOCK: u64 = 1 << 11;
const FS_MAKE_SYM: u64 = 1 << 12;
/// ABI 2: rename and link across directories.
const FS_REFER: u64 = 1 << 13;
/// ABI 3: `truncate(2)` and `O_TRUNC`.
const FS_TRUNCATE: u64 = 1 << 14;
/// ABI 5: `ioctl(2)` on a character or block device.
const FS_IOCTL_DEV: u64 = 1 << 15;
/// ABI 9: resolving a pathname unix socket created outside the domain.
const FS_RESOLVE_UNIX: u64 = 1 << 16;

/// ABI 4: bind a TCP socket.
const NET_BIND_TCP: u64 = 1 << 0;
/// ABI 4: connect a TCP socket.
const NET_CONNECT_TCP: u64 = 1 << 1;
/// ABI 10: bind a UDP socket.
const NET_BIND_UDP: u64 = 1 << 2;
/// ABI 10: set a UDP peer, and send to it.
const NET_CONNECT_SEND_UDP: u64 = 1 << 3;

/// ABI 6: an abstract unix socket outside the domain is unreachable.
const SCOPE_ABSTRACT_UNIX_SOCKET: u64 = 1 << 0;
/// ABI 6: a signal to a process outside the domain is refused.
const SCOPE_SIGNAL: u64 = 1 << 1;

/// The ABI that introduced TCP port rules.
pub const ABI_NETWORK: i32 = 4;
/// The ABI that introduced device ioctls.
const ABI_IOCTL_DEV: i32 = 5;
/// The ABI that introduced scoping.
const ABI_SCOPE: i32 = 6;
/// The ABI that introduced pathname unix socket resolution.
pub const ABI_RESOLVE_UNIX: i32 = 9;
/// The ABI that introduced UDP port rules.
const ABI_UDP: i32 = 10;

// ------------------------------------------------------------------- structs

/// `struct landlock_ruleset_attr`. It grew twice; the size passed to the kernel
/// is the one the running ABI knows.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct RulesetAttr {
    handled_access_fs: u64,
    handled_access_net: u64,
    scoped: u64,
}

/// `struct landlock_path_beneath_attr`, which is packed: twelve bytes, and the
/// kernel reads them as twelve.
#[repr(C, packed)]
#[derive(Clone, Copy, Default)]
struct PathBeneathAttr {
    allowed_access: u64,
    parent_fd: i32,
}

/// `struct landlock_net_port_attr`.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NetPortAttr {
    allowed_access: u64,
    port: u64,
}

// ---------------------------------------------------------------------- api

/// What the ruleset that was applied holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    /// The ABI the kernel answered.
    pub abi: i32,
    /// How many path rules were added.
    pub filesystem_rules: usize,
    /// How many port rules were added.
    pub network_rules: usize,
    /// Whether signals and abstract unix sockets are scoped.
    pub scoped: bool,
    /// Whether a pathname unix socket outside the grants is denied.
    ///
    /// True in `off` mode on ABI 9 and later. It is reported because it is the
    /// one right that is handled in one mode and not in the others, and an audit
    /// line that did not say so would leave a reader to infer it from the ABI.
    pub pathname_unix_denied: bool,
}

/// The landlock ABI this kernel speaks.
///
/// # Errors
///
/// Refuses when the kernel has no landlock at all. That refusal is the item's
/// hardest requirement: a kernel that cannot be confined does not run, and there
/// is no path from here to an unconfined process.
#[allow(unsafe_code)]
pub fn abi() -> Result<i32, Refusal> {
    // SAFETY: the version query is `landlock_create_ruleset(NULL, 0,
    // LANDLOCK_CREATE_RULESET_VERSION)`, which reads no memory this process owns
    // and returns an integer.
    let raw = unsafe {
        syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            std::ptr::null::<c_void>(),
            0_usize,
            LANDLOCK_CREATE_RULESET_VERSION,
        )
    };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "this kernel has no landlock ({error}); a process that cannot be confined does not run"
        )));
    }
    let abi = i32::try_from(raw).unwrap_or(i32::MAX);
    if abi < 1 {
        return Err(Refusal::landlock(format!(
            "this kernel reports landlock ABI {abi}, and ABI 1 is the floor; a process that \
             cannot be confined does not run"
        )));
    }
    Ok(abi)
}

/// Build the ruleset, add every rule, and apply it to this process.
///
/// # Errors
///
/// Refuses when a grant's inode cannot be opened, when a rule is refused, when
/// `no_new_privs` cannot be set, when `restrict_self` fails, and when the network
/// mode needs a port rule the ABI cannot express. Every refusal names what could
/// not be applied.
pub fn apply(rules: &[Rule], network: &Network, abi: i32) -> Result<Applied, Refusal> {
    if network.needs_landlock_net() && abi < ABI_NETWORK {
        return Err(Refusal::landlock(format!(
            "network mode {} needs landlock ABI {ABI_NETWORK} for a TCP port rule and this \
             kernel has ABI {abi}; a mode that cannot be applied is refused, never widened",
            network.describe()
        )));
    }

    let handled_fs = handled_fs(network, abi);
    let (handled_net, allowed_port) = match network {
        // The namespace already removes the route, and that is the whole
        // mechanism for UDP: the UDP rights are left unhandled so a denial from
        // the namespace is not disguised as a denial from the ruleset.
        Network::Off => (NET_BIND_TCP | NET_CONNECT_TCP, None),
        // `proxy` is TCP to one port. On ABI 10 the UDP rights are handled too,
        // with no port rule: a proxy is a TCP endpoint, and a mode that named
        // one port while leaving every UDP datagram free would be narrower than
        // it says.
        Network::Proxy { port, .. } => {
            let mut net = NET_BIND_TCP | NET_CONNECT_TCP;
            if abi >= ABI_UDP {
                net |= NET_BIND_UDP | NET_CONNECT_SEND_UDP;
            }
            (net, Some(*port))
        }
        Network::On => (0, None),
    };
    let scoped = if abi >= ABI_SCOPE {
        SCOPE_ABSTRACT_UNIX_SOCKET | SCOPE_SIGNAL
    } else {
        0
    };
    let pathname_unix_denied = handled_fs & FS_RESOLVE_UNIX != 0;

    let attr = RulesetAttr {
        handled_access_fs: handled_fs,
        handled_access_net: handled_net,
        scoped,
    };
    let ruleset = create_ruleset(&attr, attr_size(abi))?;

    let mut filesystem_rules = 0;
    for rule in rules {
        add_path_rule(ruleset.as_raw(), rule, handled_fs, abi)?;
        filesystem_rules += 1;
    }

    let mut network_rules = 0;
    if let Some(port) = allowed_port {
        add_port_rule(ruleset.as_raw(), port)?;
        network_rules += 1;
    }

    set_no_new_privs()?;
    restrict_self(ruleset.as_raw())?;

    Ok(Applied {
        abi,
        filesystem_rules,
        network_rules,
        scoped: scoped != 0,
        pathname_unix_denied,
    })
}

/// The filesystem rights this mode handles, cut down to the ABI.
///
/// [`fs_rights`] is the table; the one mode-dependent entry is
/// [`FS_RESOLVE_UNIX`], handled in `off` only. The reason is in the module
/// documentation, and the short form is: `off` means nothing outside the
/// namespace is reachable, and a pathname unix socket is a route to a process on
/// this machine outside it.
const fn handled_fs(network: &Network, abi: i32) -> u64 {
    let mut mask = fs_rights(abi);
    if matches!(network, Network::Off) && abi >= ABI_RESOLVE_UNIX {
        mask |= FS_RESOLVE_UNIX;
    }
    mask
}

/// Every filesystem right this ABI knows.
const fn fs_rights(abi: i32) -> u64 {
    let mut mask = FS_EXECUTE
        | FS_WRITE_FILE
        | FS_READ_FILE
        | FS_READ_DIR
        | FS_REMOVE_DIR
        | FS_REMOVE_FILE
        | FS_MAKE_CHAR
        | FS_MAKE_DIR
        | FS_MAKE_REG
        | FS_MAKE_SOCK
        | FS_MAKE_FIFO
        | FS_MAKE_BLOCK
        | FS_MAKE_SYM;
    if abi >= 2 {
        mask |= FS_REFER;
    }
    if abi >= 3 {
        mask |= FS_TRUNCATE;
    }
    if abi >= ABI_IOCTL_DEV {
        mask |= FS_IOCTL_DEV;
    }
    mask
}

/// The rights one access allows, cut down to what the ABI has.
///
/// A write grant may create the ordinary objects a cell works with: regular
/// files, directories, symlinks, sockets and FIFOs. Device nodes are
/// deliberately absent even though the ruleset handles `FS_MAKE_CHAR` and
/// `FS_MAKE_BLOCK`: creating a device node is not a cell's work, and the four
/// device *files* it needs are granted individually. A socket created inside the
/// grant is a local endpoint, not a route out; the pathname-socket right is
/// handled separately in `off` mode.
const fn allowed_rights(access: Access, abi: i32) -> u64 {
    let mask = match access {
        Access::Read => FS_READ_FILE | FS_READ_DIR,
        Access::ReadExecute => FS_READ_FILE | FS_READ_DIR | FS_EXECUTE,
        Access::ReadWrite => {
            FS_READ_FILE
                | FS_READ_DIR
                | FS_WRITE_FILE
                | FS_MAKE_REG
                | FS_MAKE_DIR
                | FS_MAKE_SYM
                | FS_MAKE_SOCK
                | FS_MAKE_FIFO
                | FS_REMOVE_FILE
                | FS_REMOVE_DIR
                | FS_REFER
                | FS_TRUNCATE
                // Device ioctls ride on the write grant because the four device
                // grants are the only device grants this profile builds. On a
                // regular file the ioctl commands that matter are exempt from
                // the right, so a read grant does not need it.
                | FS_IOCTL_DEV
        }
    };
    mask & fs_rights(abi)
}

/// The rights that mean something for a file rather than a directory.
///
/// `FS_IOCTL_DEV` is one of them: `/dev/null` and its three neighbours are
/// granted as files, and a rule on a file that carried a directory right is a
/// rule the kernel refuses to guess about.
const FILE_RIGHTS: u64 = FS_EXECUTE | FS_WRITE_FILE | FS_READ_FILE | FS_TRUNCATE | FS_IOCTL_DEV;

/// The size of `struct landlock_ruleset_attr` the running ABI understands.
const fn attr_size(abi: i32) -> usize {
    if abi >= ABI_SCOPE {
        std::mem::size_of::<RulesetAttr>()
    } else if abi >= ABI_NETWORK {
        std::mem::size_of::<RulesetAttr>() - std::mem::size_of::<u64>()
    } else {
        std::mem::size_of::<u64>()
    }
}

/// A descriptor that closes itself.
struct Fd(OwnedFd);

impl Fd {
    fn as_raw(&self) -> RawFd {
        self.0.as_raw_fd()
    }
}

#[allow(unsafe_code)]
fn create_ruleset(attr: &RulesetAttr, size: usize) -> Result<Fd, Refusal> {
    // SAFETY: `attr` is a live `repr(C)` struct of `size` bytes, which is what
    // the kernel reads for this call.
    let raw = unsafe {
        syscall(
            SYS_LANDLOCK_CREATE_RULESET,
            std::ptr::from_ref(attr),
            size,
            0_u32,
        )
    };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "landlock_create_ruleset failed ({error}); the ruleset cannot be built"
        )));
    }
    let raw = RawFd::try_from(raw).map_err(|_| {
        Refusal::landlock(format!(
            "landlock_create_ruleset returned {raw}, which is not a fd"
        ))
    })?;
    // SAFETY: the call returned a descriptor this process owns and nothing else
    // holds; `Fd` is the only owner and closes it once.
    Ok(Fd(unsafe { OwnedFd::from_raw_fd(raw) }))
}

fn path_rule_rights(path: &Path, access: Access, handled_fs: u64, abi: i32) -> u64 {
    let mut allowed = allowed_rights(access, abi) & handled_fs;
    if !path.is_dir() {
        // A rule for a file with directory rights is a rule whose rights never
        // fire, and the kernel refuses to guess whether that is what was meant.
        allowed &= FILE_RIGHTS;
        // A scoped daemon RPC socket is an explicit read-write grant on the
        // socket file itself. Other pathname sockets stay denied in off mode,
        // including any socket created under a writable directory grant.
        if access == Access::ReadWrite
            && std::fs::symlink_metadata(path).is_ok_and(|meta| meta.file_type().is_socket())
        {
            allowed |= FS_RESOLVE_UNIX & handled_fs;
        }
    }
    allowed
}

#[allow(unsafe_code)]
fn add_path_rule(ruleset: RawFd, rule: &Rule, handled_fs: u64, abi: i32) -> Result<(), Refusal> {
    let path = rule.path.as_path();
    let fd = open_path(path)?;
    let allowed = path_rule_rights(path, rule.access, handled_fs, abi);
    if allowed == 0 {
        return Err(Refusal::landlock(format!(
            "the grant on {} asks for nothing this kernel can express",
            path.display()
        )));
    }
    let attr = PathBeneathAttr {
        allowed_access: allowed,
        parent_fd: fd.as_raw(),
    };
    // SAFETY: `attr` is a live, packed `repr(C)` struct of the size the kernel
    // reads for a path-beneath rule, and `fd` is open for the duration.
    let raw = unsafe {
        syscall(
            SYS_LANDLOCK_ADD_RULE,
            c_long::from(ruleset),
            c_long::from(LANDLOCK_RULE_PATH_BENEATH),
            std::ptr::from_ref(&attr),
            0_u32,
        )
    };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "landlock_add_rule refused the grant on {}: {error}",
            path.display()
        )));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn add_port_rule(ruleset: RawFd, port: u16) -> Result<(), Refusal> {
    let attr = NetPortAttr {
        allowed_access: NET_CONNECT_TCP,
        port: u64::from(port),
    };
    // SAFETY: `attr` is a live `repr(C)` struct of the size the kernel reads for
    // a TCP port rule.
    let raw = unsafe {
        syscall(
            SYS_LANDLOCK_ADD_RULE,
            c_long::from(ruleset),
            c_long::from(LANDLOCK_RULE_NET_PORT),
            std::ptr::from_ref(&attr),
            0_u32,
        )
    };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "landlock_add_rule refused the TCP port rule for {port}: {error}"
        )));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn set_no_new_privs() -> Result<(), Refusal> {
    // SAFETY: `prctl(PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0)` sets a flag on this
    // process and reads nothing.
    let raw = unsafe {
        prctl(
            PR_SET_NO_NEW_PRIVS,
            1 as c_long,
            0 as c_long,
            0 as c_long,
            0 as c_long,
        )
    };
    if raw != 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "PR_SET_NO_NEW_PRIVS failed ({error}); landlock_restrict_self requires it"
        )));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn restrict_self(ruleset: RawFd) -> Result<(), Refusal> {
    // SAFETY: `ruleset` is a descriptor this process owns, opened by
    // `landlock_create_ruleset` and not yet restricted.
    let raw = unsafe { syscall(SYS_LANDLOCK_RESTRICT_SELF, c_long::from(ruleset), 0_u32) };
    if raw != 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "landlock_restrict_self failed ({error}); the process is not confined and does not run"
        )));
    }
    Ok(())
}

#[allow(unsafe_code)]
fn open_path(path: &Path) -> Result<Fd, Refusal> {
    let bytes = path.as_os_str().as_bytes();
    let text = CString::new(bytes).map_err(|_| {
        Refusal::profile(format!("the grant {} contains a NUL byte", path.display()))
    })?;
    // SAFETY: `text` is a NUL-terminated string that outlives the call, and
    // `O_PATH` opens no file for reading.
    let raw = unsafe { open(text.as_ptr(), O_PATH | O_CLOEXEC) };
    if raw < 0 {
        let error = std::io::Error::last_os_error();
        return Err(Refusal::landlock(format!(
            "cannot open the grant {}: {error}; a grant that cannot be applied is a refusal",
            path.display()
        )));
    }
    // SAFETY: the call returned a descriptor this process owns.
    Ok(Fd(unsafe { OwnedFd::from_raw_fd(raw) }))
}

#[cfg(test)]
mod tests {
    use super::{
        ABI_NETWORK, ABI_RESOLVE_UNIX, Access, FS_EXECUTE, FS_IOCTL_DEV, FS_MAKE_BLOCK,
        FS_MAKE_CHAR, FS_MAKE_FIFO, FS_MAKE_SOCK, FS_READ_DIR, FS_READ_FILE, FS_RESOLVE_UNIX,
        FS_TRUNCATE, Network, abi, allowed_rights, attr_size, fs_rights, handled_fs,
        path_rule_rights,
    };

    #[test]
    fn a_read_grant_never_carries_execute() {
        for abi in 1..=11 {
            let rights = allowed_rights(Access::Read, abi);
            assert_eq!(rights & FS_EXECUTE, 0, "abi {abi}");
            assert_eq!(rights & FS_READ_FILE, FS_READ_FILE, "abi {abi}");
            assert_eq!(rights & FS_READ_DIR, FS_READ_DIR, "abi {abi}");
        }
    }

    #[test]
    fn an_execute_grant_carries_execute_and_a_write_grant_does_not() {
        assert_ne!(allowed_rights(Access::ReadExecute, 6) & FS_EXECUTE, 0);
        assert_eq!(allowed_rights(Access::ReadWrite, 6) & FS_EXECUTE, 0);
    }

    #[test]
    fn a_right_from_a_newer_abi_is_never_asked_for() {
        assert_eq!(fs_rights(1) & FS_TRUNCATE, 0);
        assert_eq!(allowed_rights(Access::ReadWrite, 1) & FS_TRUNCATE, 0);
        assert_ne!(fs_rights(3) & FS_TRUNCATE, 0);
    }

    #[test]
    fn the_device_ioctl_right_arrives_with_abi_five() {
        // A device grant is a write grant, so the right has to be on that
        // access; and a rule on a file keeps it only because `FILE_RIGHTS`
        // names it. Both halves are asserted because either one missing would
        // make `ioctl` on `/dev/null` an unexplained `EPERM`.
        assert_eq!(fs_rights(4) & FS_IOCTL_DEV, 0);
        assert_eq!(allowed_rights(Access::ReadWrite, 4) & FS_IOCTL_DEV, 0);
        assert_ne!(fs_rights(5) & FS_IOCTL_DEV, 0);
        assert_ne!(allowed_rights(Access::ReadWrite, 5) & FS_IOCTL_DEV, 0);
        assert_eq!(super::FILE_RIGHTS & FS_IOCTL_DEV, FS_IOCTL_DEV);
    }

    #[test]
    fn pathname_unix_sockets_are_handled_in_off_mode_only() {
        // The finding this closes: a pathname unix socket outside every grant
        // was reachable from a cell in `off` mode, because the right that
        // refuses it was never asked for. `off` handles it; `proxy` and `on`
        // keep the machine's own IPC, which is what those modes say.
        assert_eq!(
            handled_fs(&Network::Off, ABI_RESOLVE_UNIX - 1) & FS_RESOLVE_UNIX,
            0
        );
        assert_ne!(
            handled_fs(&Network::Off, ABI_RESOLVE_UNIX) & FS_RESOLVE_UNIX,
            0
        );
        assert_ne!(handled_fs(&Network::Off, 11) & FS_RESOLVE_UNIX, 0);
        let proxy = Network::Proxy {
            host: "127.0.0.1".to_owned(),
            port: 3128,
        };
        assert_eq!(handled_fs(&proxy, 11) & FS_RESOLVE_UNIX, 0);
        assert_eq!(handled_fs(&Network::On, 11) & FS_RESOLVE_UNIX, 0);
    }

    #[test]
    fn no_grant_ever_allows_a_pathname_unix_socket() {
        // Handling the right is what refuses the socket, and the refusal has to
        // survive the grants: a grant that allowed it would hand the hole back
        // in the same ruleset that closed it.
        for abi in 1..=11 {
            for access in [Access::Read, Access::ReadExecute, Access::ReadWrite] {
                assert_eq!(
                    allowed_rights(access, abi) & FS_RESOLVE_UNIX,
                    0,
                    "{access:?} at abi {abi}"
                );
            }
        }
    }

    #[test]
    fn explicit_socket_file_grant_allows_only_that_scoped_endpoint() {
        use std::os::unix::net::UnixListener;
        let dir = std::env::temp_dir().join(format!(
            "automata-landlock-socket-grant-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap_or_else(|error| panic!("{error:?}"));
        let socket = dir.join("rpc.sock");
        let listener = UnixListener::bind(&socket).unwrap_or_else(|error| panic!("{error:?}"));
        let off = handled_fs(&Network::Off, 11);
        let on = handled_fs(&Network::On, 11);
        assert_ne!(
            path_rule_rights(&socket, Access::ReadWrite, off, 11) & FS_RESOLVE_UNIX,
            0
        );
        assert_eq!(
            path_rule_rights(&socket, Access::Read, off, 11) & FS_RESOLVE_UNIX,
            0
        );
        assert_eq!(
            path_rule_rights(&dir, Access::ReadWrite, off, 11) & FS_RESOLVE_UNIX,
            0
        );
        assert_eq!(
            path_rule_rights(&socket, Access::ReadWrite, on, 11) & FS_RESOLVE_UNIX,
            0
        );
        drop(listener);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_grant_can_create_a_socket_and_a_fifo_but_no_device() {
        // "create in" in `grant.rs` reads as if every object could be made. The
        // ordinary ones can; a device node is deliberately excluded, because a
        // cell that can create one is not a cell that is confined.
        let rights = allowed_rights(Access::ReadWrite, 11);
        assert_ne!(
            rights & FS_MAKE_SOCK,
            0,
            "a unix socket is a file to create"
        );
        assert_ne!(rights & FS_MAKE_FIFO, 0, "a FIFO is a file to create");
        assert_eq!(
            rights & FS_MAKE_CHAR,
            0,
            "device nodes are not a cell's work"
        );
        assert_eq!(
            rights & FS_MAKE_BLOCK,
            0,
            "device nodes are not a cell's work"
        );
    }

    #[test]
    fn the_ruleset_attribute_is_the_size_the_abi_knows() {
        assert_eq!(attr_size(1), 8);
        assert_eq!(attr_size(ABI_NETWORK), 16);
        assert_eq!(attr_size(6), 24);
        assert_eq!(attr_size(11), 24);
    }

    #[test]
    fn the_landlock_abi_is_read_from_the_running_kernel() {
        // Host-dependent by nature: a kernel without landlock refuses, and the
        // refusal is the answer this test checks for. It never asserts a
        // number, because the number is the host's.
        match abi() {
            Ok(abi) => assert!(abi >= 1, "an ABI below 1 is not a usable landlock"),
            Err(refusal) => {
                assert!(
                    refusal.message().contains("landlock"),
                    "the refusal must say what is missing: {}",
                    refusal.message()
                );
                // The code is what the caller branches on, and the sentence has
                // to say that the process does not run: that is the item's
                // hardest requirement, and it is checked here rather than left
                // to the reader of the source.
                assert_eq!(refusal.code(), crate::error::LANDLOCK_FAILED);
                assert!(
                    refusal.message().contains("does not run"),
                    "the refusal must say the process does not run: {}",
                    refusal.message()
                );
            }
        }
    }
}
