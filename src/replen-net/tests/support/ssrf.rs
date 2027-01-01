// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tailored support for the `ssrf` tests.

use replen_base::replen_net::{
    Client, Headers, Log, NetError, NetworkMode, Policy, Resolver, Transport, TransportResponse,
    WireRequest,
};
use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A socket address from four octets and a port.
#[must_use]
pub const fn sa(a: u8, b: u8, c: u8, d: u8, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::new(a, b, c, d)), port)
}

/// A socket address from an IPv6 address and a port.
#[must_use]
pub const fn sa6(address: Ipv6Addr, port: u16) -> SocketAddr {
    SocketAddr::new(IpAddr::V6(address), port)
}

/// A resolver that answers from a table.
#[derive(Debug, Default)]
pub struct ScriptedResolver {
    table: Mutex<HashMap<String, Vec<SocketAddr>>>,
    calls: AtomicU64,
}

impl ScriptedResolver {
    /// A resolver that knows no names.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Answer `host` with `addresses`.
    #[must_use]
    pub fn answer(self, host: &str, addresses: Vec<SocketAddr>) -> Self {
        if let Ok(mut table) = self.table.lock() {
            table.insert(host.to_ascii_lowercase(), addresses);
        }
        self
    }

    /// How many times this resolver was asked.
    #[must_use]
    pub fn calls(&self) -> u64 {
        self.calls.load(Ordering::Relaxed)
    }
}

impl Resolver for ScriptedResolver {
    fn resolve(&self, host: &str, port: u16) -> Result<Vec<SocketAddr>, NetError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let answer = self
            .table
            .lock()
            .ok()
            .and_then(|table| table.get(&host.to_ascii_lowercase()).cloned());
        answer.map_or_else(
            || {
                Err(NetError::DnsFailed {
                    host: host.to_owned(),
                    message: "the scripted resolver does not know this name".to_owned(),
                })
            },
            |addresses| {
                Ok(addresses
                    .into_iter()
                    .map(|mut address| {
                        address.set_port(port);
                        address
                    })
                    .collect())
            },
        )
    }
}

/// A transport that counts the requests that reached it.
#[derive(Default)]
pub struct ScriptedTransport {
    calls: AtomicU64,
}

impl ScriptedTransport {
    /// A transport with no replies: it answers 200 with an empty body.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// How many requests reached this transport.
    #[must_use]
    pub fn calls(&self) -> usize {
        usize::try_from(self.calls.load(Ordering::Relaxed)).unwrap_or(usize::MAX)
    }
}

impl Transport for ScriptedTransport {
    fn send(&self, _request: &WireRequest) -> Result<TransportResponse, NetError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(TransportResponse {
            status: 200,
            headers: Headers::new(),
            body: Box::new(io::Cursor::new(Vec::new())),
        })
    }
}

/// A log that discards every line; the SSRF tests never read it.
#[derive(Debug, Default)]
pub struct CapturingLog;

impl CapturingLog {
    /// A log with nothing in it.
    #[must_use]
    pub const fn new() -> Self {
        Self
    }
}

impl Log for CapturingLog {
    fn line(&self, _line: &str) {}
}

/// A policy that allows exactly these hosts over `https`, with the default
/// caps.
#[must_use]
pub fn https_for(hosts: &[&str]) -> Policy {
    hosts.iter().fold(Policy::deny_all(), |policy, host| {
        match replen_base::replen_net::AllowRule::host(host) {
            Ok(rule) => policy.allow(rule),
            // A pattern this test wrote is a bug in the test, and a policy that
            // silently allowed nothing would turn that bug into a passing
            // assertion about a refusal.
            Err(_) => policy,
        }
    })
}

/// The client every scripted test builds: `on` mode, a scripted resolver and a
/// scripted transport, a capturing log, artifacts in `dir`.
///
/// # Errors
///
/// Returns an error when the network client cannot be created.
pub fn scripted_client(
    policy: Policy,
    resolver: Arc<ScriptedResolver>,
    transport: Arc<ScriptedTransport>,
    log: Arc<CapturingLog>,
    artifacts: &std::path::Path,
) -> Result<Client, NetError> {
    Client::new(policy, NetworkMode::On, artifacts).map(|client| {
        client
            .with_resolver(resolver)
            .with_transport(transport)
            .with_log(log)
    })
}
