//! The network policy: `browser.net` is its own permission class.
//!
//! Driving an application is not reaching the network. A desktop adapter may
//! click a button that happens to save a document, and a browser adapter may
//! click a link; the first is `app.control` over a window, the second is
//! `browser.net` over a host. So the browser adapter checks every URL it is
//! asked to load - and the final URL a redirect settled on - against the
//! allowlist the workspace declared, and refuses an unlisted one **by name**.
//!
//! # The grammar is small on purpose
//!
//! An allowlist entry is one authority:
//!
//! ```text
//! 127.0.0.1:8080          one host, one port
//! localhost               one host, any port
//! https://example.test    one host, https only
//! ```
//!
//! There is no wildcard, no regular expression and no path. A wildcard rule is
//! a rule nobody can review: `*.example.test` allows every subdomain, including
//! the one an attacker registered. A path rule reads as a boundary and is not
//! one, because a redirect can land on another path on the same host anyway;
//! the host is the grant, and the browser's own same-origin policy is what
//! protects the paths inside it.
//!
//! # What is refused before the host is even compared
//!
//! A scheme that is not `http` or `https` is refused by name: `file:` reads the
//! disk, `data:` and `javascript:` execute bytes the operator never granted,
//! and `about:`. Userinfo (`user@host`) is refused because a host that appears
//! before an `@` is not the host the URL connects to, which is the oldest
//! URL-confusion trick there is.

use std::fmt;

/// The permission class a network reach needs, by name.
pub const NET_ACTION: &str = "browser.net";

/// One parsed URL, with only the parts a policy decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebUrl {
    /// The scheme, lowercased.
    pub scheme: String,
    /// The host, lowercased, with IPv6 brackets kept.
    pub host: String,
    /// The port, when the URL named one.
    pub port: Option<u16>,
    /// The path and query, as the URL wrote them.
    pub path: String,
}

impl WebUrl {
    /// Parse an absolute `http` or `https` URL.
    ///
    /// # Errors
    ///
    /// The reason the URL is not one this policy can decide on: no scheme, a
    /// scheme other than `http` and `https`, no host, userinfo, a malformed
    /// port, or a control byte.
    pub fn parse(text: &str) -> Result<Self, String> {
        if text.chars().any(char::is_control) {
            return Err(String::from("a URL may not carry a control byte"));
        }
        let Some((scheme, rest)) = text.split_once("://") else {
            return Err(String::from(
                "a URL must be absolute, with a scheme: `https://host/path`",
            ));
        };
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(format!(
                "`{scheme}` is not a scheme a browser target may load: only http and https are granted"
            ));
        }
        let (authority, path) = rest.split_once('/').map_or_else(
            || (rest, String::from("/")),
            |(authority, path)| (authority, format!("/{path}")),
        );
        if authority.contains('@') {
            return Err(String::from(
                "a URL with userinfo is refused: the host before `@` is not the host the browser connects to",
            ));
        }
        if authority.is_empty() {
            return Err(String::from("a URL must name a host"));
        }
        let (host, port) = split_authority(authority)?;
        Ok(Self {
            scheme,
            host: host.to_ascii_lowercase(),
            port,
            path,
        })
    }

    /// The port the URL connects to, with the scheme's default filled in.
    #[must_use]
    pub fn effective_port(&self) -> u16 {
        self.port
            .unwrap_or(if self.scheme == "https" { 443 } else { 80 })
    }

    /// The URL as a browser reports it: scheme, authority and path.
    #[must_use]
    pub fn render(&self) -> String {
        let port = self
            .port
            .map_or_else(String::new, |port| format!(":{port}"));
        format!("{}://{}{}{}", self.scheme, self.host, port, self.path)
    }
}

/// Split `host[:port]`, keeping IPv6 brackets.
fn split_authority(authority: &str) -> Result<(String, Option<u16>), String> {
    if let Some(rest) = authority.strip_prefix('[') {
        let Some(close) = rest.find(']') else {
            return Err(String::from(
                "an IPv6 authority is missing its closing bracket",
            ));
        };
        let host = format!("[{}]", &rest[..close]);
        let after = &rest[close + 1..];
        if after.is_empty() {
            return Ok((host, None));
        }
        let Some(port) = after.strip_prefix(':') else {
            return Err(String::from("an IPv6 authority carries no port"));
        };
        return Ok((host, Some(parse_port(port)?)));
    }
    match authority.rsplit_once(':') {
        Some((host, port)) if !host.is_empty() && !port.is_empty() => {
            Ok((host.to_owned(), Some(parse_port(port)?)))
        }
        _ => Ok((authority.to_owned(), None)),
    }
}

/// One port number.
fn parse_port(text: &str) -> Result<u16, String> {
    let port: u16 = text
        .parse()
        .map_err(|_| format!("`{text}` is not a port number"))?;
    if port == 0 {
        return Err(String::from("port 0 is not a port a browser connects to"));
    }
    Ok(port)
}

/// One allowlist entry.
#[derive(Debug, Clone, PartialEq, Eq)]
struct HostRule {
    scheme: Option<String>,
    host: String,
    port: Option<u16>,
}

/// The hosts a browser target may reach, and nothing else.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NetworkPolicy {
    allow: Vec<HostRule>,
}

/// Why an allowlist entry is not usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PolicyError {
    /// The entry is empty.
    Empty,
    /// The entry is not one authority.
    BadRule {
        /// The entry.
        rule: String,
        /// Why.
        reason: String,
    },
}

impl fmt::Display for PolicyError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PolicyError::Empty => formatter.write_str("an allowlist entry cannot be empty"),
            PolicyError::BadRule { rule, reason } => {
                write!(formatter, "`{rule}` is not a browser.net entry: {reason}")
            }
        }
    }
}

impl std::error::Error for PolicyError {}

/// Why a URL is not granted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetRefusal {
    /// The URL the caller asked for.
    pub url: String,
    /// Why it is not granted.
    pub reason: String,
}

impl fmt::Display for NetRefusal {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "`{}` is not granted: {}", self.url, self.reason)
    }
}

impl std::error::Error for NetRefusal {}

impl NetworkPolicy {
    /// A policy that grants nothing. It is the default a session starts with.
    #[must_use]
    pub fn deny_all() -> Self {
        Self::default()
    }

    /// A policy over `entries`.
    ///
    /// # Errors
    ///
    /// [`PolicyError`] when an entry is empty or is not one authority.
    pub fn new<I, S>(entries: I) -> Result<Self, PolicyError>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let mut allow = Vec::new();
        for entry in entries {
            let entry = entry.as_ref().trim();
            if entry.is_empty() {
                return Err(PolicyError::Empty);
            }
            allow.push(parse_rule(entry)?);
        }
        Ok(Self { allow })
    }

    /// Every entry, as written.
    #[must_use]
    pub fn entries(&self) -> Vec<String> {
        self.allow
            .iter()
            .map(|rule| {
                let scheme = rule
                    .scheme
                    .as_ref()
                    .map_or_else(String::new, |scheme| format!("{scheme}://"));
                let port = rule
                    .port
                    .map_or_else(String::new, |port| format!(":{port}"));
                format!("{scheme}{}{port}", rule.host)
            })
            .collect()
    }

    /// Whether `url` is granted.
    ///
    /// # Errors
    ///
    /// [`NetRefusal`] naming the URL and the reason: a scheme this policy does
    /// not carry, a host no rule names, or a port the matching rule excluded.
    pub fn check(&self, url: &str) -> Result<WebUrl, NetRefusal> {
        let parsed = WebUrl::parse(url).map_err(|reason| NetRefusal {
            url: url.to_owned(),
            reason,
        })?;
        if self.allow.is_empty() {
            return Err(NetRefusal {
                url: url.to_owned(),
                reason: String::from(
                    "the workspace declares no browser.net host, so the browser reaches nothing",
                ),
            });
        }
        for rule in &self.allow {
            if rule
                .scheme
                .as_ref()
                .is_some_and(|scheme| *scheme != parsed.scheme)
            {
                continue;
            }
            if rule.host != parsed.host {
                continue;
            }
            if let Some(port) = rule.port
                && port != parsed.effective_port()
            {
                continue;
            }
            return Ok(parsed);
        }
        Err(NetRefusal {
            url: url.to_owned(),
            reason: format!(
                "no browser.net rule names `{}`; the workspace grants {}",
                parsed.host,
                self.describe_entries()
            ),
        })
    }

    /// The entries, rendered for a refusal.
    fn describe_entries(&self) -> String {
        if self.allow.is_empty() {
            return String::from("none");
        }
        self.entries().join(", ")
    }
}

/// Parse one allowlist entry.
fn parse_rule(entry: &str) -> Result<HostRule, PolicyError> {
    let bad = |reason: &str| PolicyError::BadRule {
        rule: entry.to_owned(),
        reason: reason.to_owned(),
    };
    if entry.contains('*') {
        return Err(bad("a wildcard is not allowed: every host is named"));
    }
    let (scheme, authority) = entry
        .split_once("://")
        .map_or((None, entry), |(scheme, rest)| (Some(scheme), rest));
    if authority.contains('/') {
        return Err(bad(
            "an entry is one authority, not a path or a URL; a path rule is not a boundary",
        ));
    }
    if let Some(scheme) = scheme {
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return Err(bad("the scheme is not http or https"));
        }
    }
    if authority.contains('@') {
        return Err(bad("an entry names a host, not a user"));
    }
    let (host, port) = split_authority(authority).map_err(|reason| bad(&reason))?;
    if host.is_empty() {
        return Err(bad("the entry has no host"));
    }
    Ok(HostRule {
        scheme: scheme.map(str::to_ascii_lowercase),
        host: host.to_ascii_lowercase(),
        port,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_policy_grants_nothing_and_names_the_class() -> Result<(), Box<dyn std::error::Error>>
    {
        let policy = NetworkPolicy::deny_all();
        let refusal = policy.check("http://127.0.0.1:8080/");
        let refusal = match refusal {
            Ok(url) => panic!("the empty policy granted {}", url.render()),
            Err(refusal) => refusal,
        };
        assert!(refusal.reason.contains("browser.net"), "{}", refusal.reason);
        assert!(refusal.reason.contains("nothing"), "{}", refusal.reason);
        Ok(())
    }

    #[test]
    fn a_host_and_port_rule_matches_exactly_that_authority()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = NetworkPolicy::new(["127.0.0.1:8080"])?;
        assert!(policy.check("http://127.0.0.1:8080/form").is_ok());
        assert!(policy.check("https://127.0.0.1:8080/form").is_ok());
        assert!(policy.check("http://127.0.0.1:9090/form").is_err());
        assert!(policy.check("http://localhost:8080/form").is_err());
        Ok(())
    }

    #[test]
    fn a_host_rule_matches_any_port_and_a_scheme_narrows_it()
    -> Result<(), Box<dyn std::error::Error>> {
        let policy = NetworkPolicy::new(["example.test"])?;
        assert!(policy.check("http://example.test/").is_ok());
        assert!(policy.check("https://example.test:8443/").is_ok());
        assert!(policy.check("http://EXAMPLE.TEST/").is_ok());
        let secure = NetworkPolicy::new(["https://example.test"])?;
        assert!(secure.check("https://example.test/").is_ok());
        assert!(secure.check("http://example.test/").is_err());
        Ok(())
    }

    #[test]
    fn a_scheme_outside_http_and_https_is_refused_by_name() {
        let Ok(policy) = NetworkPolicy::new(["127.0.0.1:8080"]) else {
            panic!("the rule is valid");
        };
        for url in [
            "file:///etc/passwd",
            "data:text/html,<h1>x</h1>",
            "javascript:alert(1)",
            "about:blank",
        ] {
            let refusal = policy.check(url);
            let Err(refusal) = refusal else {
                panic!("`{url}` was granted");
            };
            assert!(
                refusal.reason.contains("only http and https")
                    || refusal.reason.contains("absolute"),
                "unexpected reason for `{url}`: {}",
                refusal.reason
            );
        }
    }

    #[test]
    fn userinfo_is_refused_because_the_host_before_at_is_not_the_host() {
        let Ok(policy) = NetworkPolicy::new(["example.test"]) else {
            panic!("the rule is valid");
        };
        let Err(refusal) = policy.check("https://example.test@evil.test/") else {
            panic!("the URL with userinfo was granted");
        };
        assert!(refusal.reason.contains("userinfo"), "{}", refusal.reason);
    }

    #[test]
    fn a_wildcard_or_path_entry_is_refused() {
        for entry in ["*.example.test", "example.test/admin", "http://"] {
            assert!(
                matches!(
                    NetworkPolicy::new([entry]),
                    Err(PolicyError::BadRule { .. })
                ),
                "`{entry}` was accepted"
            );
        }
        assert!(matches!(NetworkPolicy::new([" "]), Err(PolicyError::Empty)));
    }

    #[test]
    fn the_refusal_names_the_url_and_the_granted_hosts() -> Result<(), Box<dyn std::error::Error>> {
        let policy = NetworkPolicy::new(["127.0.0.1:8080", "localhost"])?;
        let refusal = policy.check("https://evil.test/").err();
        let Some(refusal) = refusal else {
            panic!("evil.test was granted");
        };
        assert!(refusal.url.contains("evil.test"), "{}", refusal.url);
        assert!(
            refusal.reason.contains("127.0.0.1:8080"),
            "{}",
            refusal.reason
        );
        assert!(refusal.reason.contains("localhost"), "{}", refusal.reason);
        Ok(())
    }
}
