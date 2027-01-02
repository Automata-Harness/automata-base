//! The three network modes, and what each one means to a client.
//!
//! `off`, `proxy` and `on`, the same three values `replen-sandbox` uses, and the
//! same reason for three: a boolean `network = false` that is honoured by "we
//! could not apply the restriction, so we ran anyway" is indistinguishable at
//! the call site from a process that is genuinely offline.
//!
//! | Mode | What this client does |
//! |---|---|
//! | [`NetworkMode::Off`] | nothing. No name is resolved, no socket is opened, no request is built |
//! | [`NetworkMode::Proxy`] | resolves and checks the target, then sends it through the proxy |
//! | [`NetworkMode::On`] | resolves and checks the target, then connects to the address it checked |
//!
//! # Why the mode is parsed from text here
//!
//! `replen-sandbox` owns the type. This crate does not depend on it: the census
//! declares `replen-net`'s dependencies and `replen-sandbox` is not one of them, so
//! the boundary between the two is the wire form `off`, `on` or
//! `proxy:HOST:PORT` that the launcher's argv carries. [`NetworkMode::parse`]
//! accepts exactly that grammar and applies the same rules - a proxy that is not
//! loopback is refused - so a mode cannot change meaning by crossing the
//! boundary. When the census grants the edge, this type becomes a `From`
//! conversion and the grammar moves back to one place.
//!
//! # The gap `proxy` leaves, stated where it is defined
//!
//! In `proxy` mode the proxy resolves the target, not this client, so pinning a
//! checked address to the connection is the proxy's job and not ours. The check
//! still runs here, before the request is handed over: a name that resolves to a
//! private address is refused, and the proxy is never asked. What cannot be
//! guaranteed is that the proxy's second lookup returns the same answer. A run
//! that must reach nothing uses `off`; a run that must reach one host uses `on`
//! with an allowlist of one.

use core::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use crate::replen_net::error::NetError;

/// The prefix a proxy mode is written with, as `replen-sandbox` writes it.
pub const PROXY_PREFIX: &str = "proxy:";

/// A proxy endpoint, `HOST:PORT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyEndpoint {
    host: String,
    port: u16,
}

impl ProxyEndpoint {
    /// Parse `HOST:PORT`, accepting a bracketed IPv6 literal.
    ///
    /// # Errors
    ///
    /// Refuses anything that is not a host and a port, and refuses port 0,
    /// which is not an endpoint a client can dial.
    pub fn parse(text: &str) -> Result<Self, NetError> {
        let bad = |reason: &str| NetError::BadMode {
            text: format!("{PROXY_PREFIX}{text} ({reason})"),
        };
        let (host, port) = if let Some(rest) = text.strip_prefix('[') {
            let (host, tail) = rest
                .split_once(']')
                .ok_or_else(|| bad("an IPv6 literal needs its closing `]`"))?;
            let port = tail
                .strip_prefix(':')
                .ok_or_else(|| bad("an IPv6 literal needs `:PORT` after the `]`"))?;
            (host.to_owned(), port)
        } else {
            let (host, port) = text
                .rsplit_once(':')
                .ok_or_else(|| bad("it needs a `:PORT`"))?;
            (host.to_owned(), port)
        };
        if host.is_empty() {
            return Err(bad("the host is empty"));
        }
        let port: u16 = port.parse().map_err(|_| bad("the port is not a number"))?;
        if port == 0 {
            return Err(bad("port 0 is not an endpoint"));
        }
        Ok(Self { host, port })
    }

    /// The host, as it was written.
    #[must_use]
    pub fn host(&self) -> &str {
        &self.host
    }

    /// The port.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.port
    }

    /// Whether this endpoint is on the machine the process runs on.
    #[must_use]
    pub fn is_loopback(&self) -> bool {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        host.eq_ignore_ascii_case("localhost")
            || host.eq_ignore_ascii_case("ip6-localhost")
            || host
                .parse::<IpAddr>()
                .is_ok_and(|address| address.is_loopback())
    }

    /// The addresses a proxy host may be dialled at, without a resolver.
    ///
    /// The endpoint is loopback by construction, so this is a table and not a
    /// lookup: a literal answers itself, and the two loopback names answer the
    /// two loopback addresses. Resolving here would be a DNS call at
    /// construction, and a client that resolves a name it has already been told
    /// is loopback is a client that can be told something else.
    #[must_use]
    pub fn addresses(&self) -> Vec<SocketAddr> {
        let host = self.host.trim_start_matches('[').trim_end_matches(']');
        if let Ok(address) = host.parse::<IpAddr>() {
            return vec![SocketAddr::new(address, self.port)];
        }
        vec![
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), self.port),
            SocketAddr::new(IpAddr::V6(Ipv6Addr::LOCALHOST), self.port),
        ]
    }

    /// The endpoint as `HOST:PORT`, bracketing an IPv6 literal.
    #[must_use]
    pub fn wire(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The URL a proxy is configured with.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.wire())
    }
}

impl fmt::Display for ProxyEndpoint {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.wire())
    }
}

/// What a client may reach, given to it rather than decided by it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkMode {
    /// No route at all. The client refuses before it resolves anything.
    Off,
    /// Through one loopback proxy.
    Proxy(ProxyEndpoint),
    /// Direct, with the host policy still applied.
    On,
}

impl NetworkMode {
    /// The mode a client gets when nobody said otherwise.
    ///
    /// `off`, for the reason `replen-sandbox` gives the kernel the same default: a
    /// default that reaches the network is a default that leaks, and a request
    /// that nobody chose is a request nobody can replay.
    #[must_use]
    pub const fn default_for_client() -> Self {
        Self::Off
    }

    /// Parse `off`, `on` or `proxy:HOST:PORT`.
    ///
    /// # Errors
    ///
    /// [`NetError::BadMode`] for an unknown name or a malformed endpoint, and
    /// [`NetError::ProxyNotLoopback`] for a proxy that is not on this machine.
    pub fn parse(text: &str) -> Result<Self, NetError> {
        match text {
            "off" => Ok(Self::Off),
            "on" => Ok(Self::On),
            other => {
                let Some(endpoint) = other.strip_prefix(PROXY_PREFIX) else {
                    return Err(NetError::BadMode {
                        text: other.to_owned(),
                    });
                };
                let endpoint = ProxyEndpoint::parse(endpoint)?;
                if !endpoint.is_loopback() {
                    return Err(NetError::ProxyNotLoopback {
                        host: endpoint.host().to_owned(),
                    });
                }
                Ok(Self::Proxy(endpoint))
            }
        }
    }

    /// The wire form, which is what `replen-sandbox` carries.
    #[must_use]
    pub fn wire(&self) -> String {
        match self {
            Self::Off => "off".to_owned(),
            Self::On => "on".to_owned(),
            Self::Proxy(endpoint) => format!("{PROXY_PREFIX}{}", endpoint.wire()),
        }
    }

    /// Whether a request may be made at all.
    #[must_use]
    pub const fn allows_requests(&self) -> bool {
        !matches!(self, Self::Off)
    }

    /// The mode as a clause a refusal can carry.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Off => "off - no request is made".to_owned(),
            Self::On => "on - direct, with the host policy applied".to_owned(),
            Self::Proxy(endpoint) => format!(
                "proxy - through {}, with the host policy applied before the handover",
                endpoint.url()
            ),
        }
    }
}

impl fmt::Display for NetworkMode {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.wire())
    }
}

#[cfg(test)]
mod tests {
    use super::{NetworkMode, ProxyEndpoint};
    use crate::replen_net::error::NetError;

    #[test]
    fn the_three_wire_forms_round_trip() {
        for text in ["off", "on", "proxy:127.0.0.1:3128"] {
            let mode = NetworkMode::parse(text);
            assert!(mode.is_ok(), "{text}: {mode:?}");
            if let Ok(mode) = mode {
                assert_eq!(mode.wire(), text);
            }
        }
    }

    #[test]
    fn a_remote_proxy_is_refused() {
        let refused = NetworkMode::parse("proxy:10.0.0.1:3128");
        assert!(
            matches!(refused, Err(NetError::ProxyNotLoopback { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn an_unknown_mode_is_refused() {
        assert!(matches!(
            NetworkMode::parse("maybe"),
            Err(NetError::BadMode { .. })
        ));
        assert!(matches!(
            NetworkMode::parse("proxy:127.0.0.1"),
            Err(NetError::BadMode { .. })
        ));
        assert!(matches!(
            NetworkMode::parse("proxy:127.0.0.1:0"),
            Err(NetError::BadMode { .. })
        ));
    }

    #[test]
    fn only_off_refuses_requests() {
        assert!(!NetworkMode::Off.allows_requests());
        assert!(NetworkMode::On.allows_requests());
        let proxy = NetworkMode::parse("proxy:127.0.0.1:3128");
        assert!(proxy.is_ok_and(|mode| mode.allows_requests()));
    }

    #[test]
    fn a_loopback_name_answers_its_addresses_without_a_lookup() {
        let endpoint = ProxyEndpoint::parse("localhost:3128");
        assert!(endpoint.is_ok());
        if let Ok(endpoint) = endpoint {
            let addresses = endpoint.addresses();
            assert_eq!(addresses.len(), 2, "{addresses:?}");
            assert!(addresses.iter().all(|address| address.ip().is_loopback()));
            assert!(addresses.iter().all(|address| address.port() == 3128));
        }
    }

    #[test]
    fn an_ipv6_proxy_literal_is_accepted_and_bracketed() {
        let endpoint = ProxyEndpoint::parse("[::1]:3128");
        assert!(endpoint.is_ok(), "{endpoint:?}");
        if let Ok(endpoint) = endpoint {
            assert!(endpoint.is_loopback());
            assert_eq!(endpoint.wire(), "[::1]:3128");
            assert_eq!(endpoint.addresses().len(), 1);
        }
    }
}
