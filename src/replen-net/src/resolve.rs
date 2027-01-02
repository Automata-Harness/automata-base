//! Where a name becomes an address, behind a seam a test can script.
//!
//! Resolution is the step that makes SSRF possible, so it is a trait with one
//! method and the check happens on its answer. A client that resolved inside its
//! transport could not be tested without a network, and a check that could not
//! be tested is a check nobody trusts.
//!
//! # The rebinding window, and how it is closed
//!
//! Checking the answer and then letting the transport resolve the name again
//! leaves a window: the first answer is public, the second is
//! `169.254.169.254`, and the request goes to the second one. So the answer is
//! not just checked, it is *pinned*: [`crate::replen_net::transport::PinnedResolver`] hands
//! the checked addresses to `reqwest`, and a name with no pin cannot be resolved
//! at all. The transport has no way to ask the system a second time.

use std::net::{IpAddr, SocketAddr, ToSocketAddrs};

use crate::replen_net::error::NetError;

/// What turns a host and a port into addresses.
pub trait Resolver: Send + Sync {
    /// Resolve `host` at `port`.
    ///
    /// # Errors
    ///
    /// [`NetError::DnsFailed`] when the name cannot be resolved. An empty answer
    /// is a failure too, and is reported as one rather than as an empty list,
    /// because "resolved to nothing" and "allowed" are the same thing to a
    /// caller that only counts addresses.
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError>;
}

/// The system resolver, which is the only thing in this crate that asks the
/// operating system a question.
///
/// An address literal answers itself and never reaches a resolver, which is what
/// keeps a loopback test a loopback test.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
        if let Ok(address) = host.parse::<IpAddr>() {
            return Ok(vec![SocketAddr::new(address, port)]);
        }
        let addresses: Vec<SocketAddr> = (host, port)
            .to_socket_addrs()
            .map_err(|error| NetError::DnsFailed {
                host: host.to_owned(),
                message: error.to_string(),
            })?
            .collect();
        if addresses.is_empty() {
            return Err(NetError::DnsFailed {
                host: host.to_owned(),
                message: "it resolved to no address".to_owned(),
            });
        }
        Ok(addresses)
    }
}
