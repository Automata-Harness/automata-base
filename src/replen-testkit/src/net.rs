//! The network shim: a socket can only be opened through a [`Net`].
//!
//! This is not `replen-net`. It is the test-side stand-in, and it exists for one
//! reason: a test that wants to prove something about HTTP must be able to say
//! "and this opened nothing", and then have that be checkable.
//!
//! The default is [`Policy::Deny`]. A test that genuinely needs a socket -- the
//! control test that proves this shim is not a no-op -- asks for
//! [`Policy::LoopbackOnly`] and gets loopback literals and nothing else. There
//! is no `Allow` policy: the offline gate runs with no network, and a test that
//! needs the internet is an integration or live test, not this.
//!
//! Every call is recorded before the policy is consulted, so a refused attempt
//! is visible rather than silent. That is what [`crate::replen_testkit::guard::NoNetwork`]
//! reads when it decides whether the test passed.

use core::fmt;
use std::cell::{Cell, RefCell};
use std::io;
use std::net::{IpAddr, SocketAddr, TcpStream};

/// What a [`Net`] will let out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Policy {
    /// Nothing. Every attempt is refused before the OS is touched, so a refused
    /// `connect` cannot even resolve a name.
    Deny,
    /// Loopback literals only. A name is refused rather than resolved: DNS is
    /// the network call, and it is the one a test forgets it made.
    LoopbackOnly,
}

impl Policy {
    /// The policy as it appears in a refusal.
    #[must_use]
    pub const fn label(self) -> &'static str {
        match self {
            Self::Deny => "deny",
            Self::LoopbackOnly => "loopback-only",
        }
    }
}

impl fmt::Display for Policy {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.label())
    }
}

/// Why a socket was not opened.
#[derive(Debug)]
pub enum NetError {
    /// The policy refused it. Nothing reached the operating system.
    Blocked {
        /// What the caller asked for.
        target: String,
        /// The policy that refused.
        policy: Policy,
    },
    /// Loopback-only was asked for a name or a non-loopback address.
    NotLoopback {
        /// What the caller asked for.
        target: String,
    },
    /// Loopback-only was asked to resolve a name. Names are never resolved.
    NameNotResolved {
        /// The name.
        name: String,
    },
    /// The operating system refused the connection.
    Refused {
        /// What the caller asked for.
        target: String,
        /// The error kind, which is what a test can assert on without
        /// depending on the platform's message text.
        kind: io::ErrorKind,
        /// The platform's message, for the log.
        message: String,
    },
}

impl fmt::Display for NetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blocked { target, policy } => {
                write!(formatter, "the {policy} policy refused {target}")
            }
            Self::NotLoopback { target } => {
                write!(formatter, "{target} is not a loopback literal")
            }
            Self::NameNotResolved { name } => {
                write!(formatter, "{name} is a name and this policy never resolves")
            }
            Self::Refused {
                target,
                kind,
                message,
            } => write!(formatter, "{target} was refused ({kind:?}): {message}"),
        }
    }
}

impl std::error::Error for NetError {}

/// The connect site a [`Net`] uses.
///
/// A function pointer rather than a generic parameter so the production handle
/// stays one type, and a unit test can substitute a probe and prove that
/// [`Policy::Deny`] never reaches the operating system. The one real value is
/// the closure in [`Net::with`], which is also the crate's only
/// `TcpStream::connect` site; `tests/source_checks.rs` refuses a second.
type Dial = fn(SocketAddr) -> io::Result<TcpStream>;

/// A network handle with a policy and a record of what was asked of it.
///
/// Not `Clone`: the record is the point, and a clone would be a second, silent
/// record.
#[derive(Debug)]
pub struct Net {
    policy: Policy,
    attempts: RefCell<Vec<String>>,
    sockets: Cell<u64>,
    dial: Dial,
}

impl Net {
    /// A handle that refuses everything.
    #[must_use]
    pub fn deny() -> Self {
        Self::with(Policy::Deny)
    }

    /// A handle that allows loopback literals and nothing else.
    #[must_use]
    pub fn loopback_only() -> Self {
        Self::with(Policy::LoopbackOnly)
    }

    /// A handle with an explicit policy.
    #[must_use]
    pub fn with(policy: Policy) -> Self {
        Self {
            policy,
            attempts: RefCell::new(Vec::new()),
            sockets: Cell::new(0),
            dial: |address| TcpStream::connect(address),
        }
    }

    /// The policy.
    pub const fn policy(&self) -> Policy {
        self.policy
    }

    /// Open a TCP connection to `target`, if the policy allows it.
    ///
    /// # Errors
    ///
    /// [`NetError::Blocked`] under [`Policy::Deny`], [`NetError::NotLoopback`]
    /// when the target is not a loopback literal, and [`NetError::Refused`]
    /// when the connection itself fails.
    pub fn connect(&self, target: &str) -> Result<TcpStream, NetError> {
        self.attempt(target);
        match self.policy {
            Policy::Deny => Err(NetError::Blocked {
                target: target.to_owned(),
                policy: self.policy,
            }),
            Policy::LoopbackOnly => {
                let address: SocketAddr = match target.parse() {
                    Ok(address) => address,
                    // A name is not a literal. Refusing here is what keeps DNS
                    // out of a test that believed it was offline.
                    Err(_) => {
                        return Err(NetError::NotLoopback {
                            target: target.to_owned(),
                        });
                    }
                };
                if !address.ip().is_loopback() {
                    return Err(NetError::NotLoopback {
                        target: target.to_owned(),
                    });
                }
                let stream = (self.dial)(address).map_err(|error| NetError::Refused {
                    target: target.to_owned(),
                    kind: error.kind(),
                    message: error.to_string(),
                })?;
                self.sockets.set(self.sockets.get().saturating_add(1));
                Ok(stream)
            }
        }
    }

    /// Resolve `name`, if the policy allows it.
    ///
    /// Only a literal is ever answered: no policy here performs a DNS lookup,
    /// because a lookup is a network call and this shim exists to keep them out.
    ///
    /// # Errors
    ///
    /// [`NetError::Blocked`] under [`Policy::Deny`], and
    /// [`NetError::NameNotResolved`] when the name is not a literal.
    pub fn resolve(&self, name: &str) -> Result<Vec<IpAddr>, NetError> {
        self.attempt(name);
        match self.policy {
            Policy::Deny => Err(NetError::Blocked {
                target: name.to_owned(),
                policy: self.policy,
            }),
            Policy::LoopbackOnly => name.parse().map_or_else(
                |_| {
                    Err(NetError::NameNotResolved {
                        name: name.to_owned(),
                    })
                },
                |address| Ok(vec![address]),
            ),
        }
    }

    /// Every target asked for, in order, refused or not.
    pub fn attempts(&self) -> u64 {
        u64::try_from(self.attempts.borrow().len()).unwrap_or(u64::MAX)
    }

    /// The first target asked for, if any.
    pub fn first_attempt(&self) -> Option<String> {
        self.attempts.borrow().first().cloned()
    }

    /// How many sockets this handle actually opened.
    pub const fn sockets_opened(&self) -> u64 {
        self.sockets.get()
    }

    fn attempt(&self, target: &str) {
        self.attempts.borrow_mut().push(target.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use super::{Net, NetError, Policy, SocketAddr, TcpStream};
    use std::io::{self, Read, Write};
    use std::net::{IpAddr, TcpListener};
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn deny_refuses_without_touching_the_os() -> Result<(), Box<dyn std::error::Error>> {
        let net = Net::deny();
        let error = net.connect("example.com:443").err();
        assert!(
            matches!(error, Some(NetError::Blocked { .. })),
            "unexpected: {error:?}"
        );
        assert_eq!(net.attempts(), 1);
        assert_eq!(net.sockets_opened(), 0);
        assert_eq!(net.first_attempt().as_deref(), Some("example.com:443"));
        Ok(())
    }

    #[test]
    fn deny_refuses_resolution_too() -> Result<(), Box<dyn std::error::Error>> {
        let net = Net::deny();
        assert!(net.resolve("example.com").is_err());
        assert_eq!(net.attempts(), 1);
        Ok(())
    }

    /// The connect site is behind the policy: a probe standing in for the
    /// operating system is never reached while the policy is [`Policy::Deny`].
    ///
    /// This is the runtime half of the no-network claim. The source half is
    /// `tests/source_checks.rs`, which refuses a second `TcpStream::connect`
    /// site anywhere in the crate; together they cover both shapes of the
    /// mutation that made this test necessary -- a `connect` written into the
    /// deny arm, and a raw `connect` written anywhere else.
    #[test]
    fn deny_never_reaches_the_connect_site() {
        static CONNECTS: AtomicU64 = AtomicU64::new(0);

        fn probe(_address: SocketAddr) -> io::Result<TcpStream> {
            CONNECTS.fetch_add(1, Ordering::SeqCst);
            Err(io::Error::new(
                io::ErrorKind::ConnectionRefused,
                "the probe must never run",
            ))
        }

        let net = Net {
            policy: Policy::Deny,
            attempts: std::cell::RefCell::new(Vec::new()),
            sockets: std::cell::Cell::new(0),
            dial: probe,
        };
        let error = net.connect("127.0.0.1:1").err();
        assert!(
            matches!(error, Some(NetError::Blocked { .. })),
            "the deny policy must refuse before the connect site, got {error:?}"
        );
        assert_eq!(
            CONNECTS.load(Ordering::SeqCst),
            0,
            "Policy::Deny reached the operating system's connect site"
        );
        assert_eq!(net.sockets_opened(), 0);
    }

    #[test]
    fn loopback_only_resolves_a_literal_without_dns() -> Result<(), Box<dyn std::error::Error>> {
        let net = Net::loopback_only();
        let addresses = net.resolve("127.0.0.1")?;
        assert_eq!(addresses, vec![IpAddr::from([127, 0, 0, 1])]);
        assert_eq!(net.attempts(), 1);
        assert!(
            net.resolve("localhost").is_err(),
            "a name is refused rather than resolved"
        );
        Ok(())
    }

    #[test]
    fn loopback_only_refuses_a_name() -> Result<(), Box<dyn std::error::Error>> {
        let net = Net::loopback_only();
        let error = net.connect("localhost:1").err();
        assert!(
            matches!(error, Some(NetError::NotLoopback { .. })),
            "a name must not be resolved, got {error:?}"
        );
        assert_eq!(net.sockets_opened(), 0);
        Ok(())
    }

    #[test]
    fn loopback_only_refuses_a_public_address() -> Result<(), Box<dyn std::error::Error>> {
        let net = Net::loopback_only();
        let error = net.connect("192.0.2.1:80").err();
        assert!(
            matches!(error, Some(NetError::NotLoopback { .. })),
            "unexpected: {error:?}"
        );
        Ok(())
    }

    /// The control for every refusal test above: this shim is a real socket
    /// path, not a function that always says no.
    #[test]
    fn loopback_only_opens_a_real_connection() -> Result<(), Box<dyn std::error::Error>> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let address = listener.local_addr()?;
        let net = Net::loopback_only();
        let mut client = net.connect(&address.to_string())?;
        let (mut server, _) = listener.accept()?;
        client.write_all(b"ping")?;
        let mut buffer = [0u8; 4];
        server.read_exact(&mut buffer)?;
        assert_eq!(&buffer, b"ping");
        assert_eq!(net.sockets_opened(), 1);
        assert_eq!(net.policy(), Policy::LoopbackOnly);
        Ok(())
    }
}
