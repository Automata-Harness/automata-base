//! Three network modes, and no boolean.
//!
//! The item that owns this layer says the modes are `off`, `proxy` and `on`, and
//! that `off` means a network namespace with no route out of it. The reason it
//! is three values rather than a flag is the failure this crate exists to
//! prevent: a boolean `network = false` that is honoured by "we could not apply
//! the restriction, so we ran anyway" is indistinguishable, at the call site,
//! from a process that is genuinely offline. A mode is a claim, and a claim that
//! cannot be honoured is refused rather than weakened.
//!
//! # What each mode actually means
//!
//! | Mode | What holds | What it is worth |
//! |---|---|---|
//! | [`NetworkMode::Off`] | a new network namespace, created before the ruleset | no route out of the namespace, so nothing outside it is reachable: not TCP, not UDP. The process is uid 0 inside its own user namespace and can bring the namespace's loopback up; that loopback reaches only the namespace |
//! | [`NetworkMode::Proxy`] | a landlock rule allowing `connect` to one TCP port, and nothing else; from ABI 10 the UDP rights are handled with no port rule | the local proxy is reachable; every other TCP port is refused, and UDP is refused outright |
//! | [`NetworkMode::On`] | nothing | the process reaches the network as the daemon does |
//!
//! `Off` needs a network namespace, and a namespace needs `unshare`. Where the
//! kernel refuses that call, `off` is refused too: the alternative is a mode
//! named "off" that lets a DNS lookup through, and a name that lies is worse
//! than a start that fails. The ruleset does not ask for the UDP rights in `off`
//! mode on purpose: the namespace is the mechanism there, and a denial from the
//! ruleset would look identical to a denial from the namespace from the inside,
//! which is how a missing namespace would go unnoticed.
//!
//! # The limit of `proxy`, stated where it is defined
//!
//! Landlock filters **ports**, not addresses. A rule allowing `connect` to port
//! 3128 allows port 3128 on every address the machine can reach, and it says
//! nothing about what the connection carries. So `proxy` is a narrowing of TCP,
//! not a guarantee that the process talks to the proxy and nobody else: the proxy
//! is loopback, the environment points at it, and a process that dials port 3128
//! elsewhere is stopped by the broker's `net.http` policy and not by the ruleset.
//! A run that must reach nothing uses `off`. On ABI 10 and later `proxy` also
//! handles the UDP rights and grants no UDP port, so UDP is refused; on an older
//! kernel landlock does not mediate UDP at all, and the table above is the whole
//! of what `proxy` claims.

use crate::replen_sandbox::error::NetworkRefusal;

/// The prefix a proxy mode is written with.
pub const PROXY_PREFIX: &str = "proxy:";

/// A TCP endpoint, `HOST:PORT`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    host: String,
    port: u16,
}

impl Endpoint {
    /// Parse `HOST:PORT`, accepting a bracketed IPv6 literal.
    ///
    /// # Errors
    ///
    /// Refuses anything that is not a host and a port, and refuses port 0,
    /// which is not an endpoint a client can dial.
    pub fn parse(text: &str) -> Result<Self, NetworkRefusal> {
        let bad = |detail: &str| NetworkRefusal::BadEndpoint {
            text: text.to_owned(),
            detail: detail.to_owned(),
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
            || host == "::1"
            || host.starts_with("127.")
            || host.eq_ignore_ascii_case("ip6-localhost")
    }

    /// The endpoint in the `host:port` form the launcher's argv carries.
    #[must_use]
    pub fn wire(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }

    /// The URL a client is told to use.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://{}", self.wire())
    }
}

impl std::fmt::Display for Endpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.wire())
    }
}

/// What a confined process may reach.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NetworkMode {
    /// No route at all: a new network namespace, created before the ruleset.
    Off,
    /// TCP to one loopback port, which is the proxy.
    Proxy(Endpoint),
    /// Nothing is restricted. Named, chosen, and never a default.
    On,
}

impl NetworkMode {
    /// The mode a kernel gets when nobody said otherwise.
    ///
    /// `off`, because a default that reaches the network is a default that
    /// leaks: a cell that fetches a page during a run is a run that does not
    /// replay.
    #[must_use]
    pub const fn default_for_kernel() -> Self {
        Self::Off
    }

    /// Parse `off`, `on` or `proxy:HOST:PORT`.
    ///
    /// # Errors
    ///
    /// Refuses an unknown name, a malformed endpoint, and a proxy endpoint that
    /// is not loopback.
    pub fn parse(text: &str) -> Result<Self, NetworkRefusal> {
        match text {
            "off" => Ok(Self::Off),
            "on" => Ok(Self::On),
            other => {
                let Some(endpoint) = other.strip_prefix(PROXY_PREFIX) else {
                    return Err(NetworkRefusal::UnknownMode {
                        text: other.to_owned(),
                    });
                };
                let endpoint = Endpoint::parse(endpoint)?;
                if !endpoint.is_loopback() {
                    return Err(NetworkRefusal::NotLoopback {
                        host: endpoint.host().to_owned(),
                        port: endpoint.port(),
                    });
                }
                Ok(Self::Proxy(endpoint))
            }
        }
    }

    /// The form the launcher's argv carries.
    #[must_use]
    pub fn wire(&self) -> String {
        match self {
            Self::Off => "off".to_owned(),
            Self::On => "on".to_owned(),
            Self::Proxy(endpoint) => format!("{PROXY_PREFIX}{}", endpoint.wire()),
        }
    }

    /// Whether this mode needs a network namespace of its own.
    ///
    /// Only `off` does. `proxy` keeps the machine's network and narrows TCP with
    /// a ruleset, and `on` narrows nothing.
    #[must_use]
    pub const fn needs_namespace(&self) -> bool {
        matches!(self, Self::Off)
    }

    /// Whether a TCP connection to `port` is permitted.
    ///
    /// This is the port half of the ruleset, as a function, so a caller can say
    /// what the mode allows without building one. `off` answers `false` for
    /// every port, and the namespace is what makes that true for the protocols
    /// landlock does not mediate. `proxy` answers `true` for its own port only;
    /// the ruleset refuses every other TCP port, and on ABI 10 it refuses UDP
    /// outright.
    #[must_use]
    pub const fn allows_port(&self, port: u16) -> bool {
        match self {
            Self::Off => false,
            Self::On => true,
            Self::Proxy(endpoint) => endpoint.port() == port,
        }
    }

    /// The mode as a clause a sentence can carry.
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Off => "off - a network namespace with no route out of it".to_owned(),
            Self::On => "on - unrestricted, as the daemon".to_owned(),
            Self::Proxy(endpoint) => format!(
                "proxy - TCP to port {} only; the proxy is {} and landlock filters ports, \
                 not addresses",
                endpoint.port(),
                endpoint.url()
            ),
        }
    }
}

impl std::fmt::Display for NetworkMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.wire())
    }
}
