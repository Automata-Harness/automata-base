//! What a client may ask for: method, scheme, host, port and path.
//!
//! The policy is an allowlist, and an empty one allows nothing. That direction
//! is not a style choice: a deny-list of hosts is a list that is always one
//! entry behind, and the failure it produces is a request to a host nobody
//! thought of.
//!
//! Five things are checked, in this order, because the order is the sentence a
//! refusal reads best in:
//!
//! 1. the **method**, against a closed set;
//! 2. the **scheme**, `https` unless [`Policy::allow_http`] was called;
//! 3. the **host**, against the rules;
//! 4. the **port**, the scheme's default unless the rule names one;
//! 5. the **path**, unconstrained unless the rule names a prefix.
//!
//! A target is permitted when *at least one* rule permits all of it. Two rules
//! for one host are therefore a union, which is what an operator writing two
//! rules means, and the refusal names the rule that came closest, because
//! "the port was wrong" is actionable and "no rule matched" is not.
//!
//! # What this is not
//!
//! The policy is not the permission model. `docs/permissions.md` gives an
//! outbound request the action `net.http` and the resource
//! `scheme://host:port/path`, which is exactly [`Target::resource`] and is
//! query-free, so a `Broker` check is the same question asked of the
//! workspace's rules and answered with an explanation. This crate applies the
//! narrower policy a client was constructed with; the broker decides whether
//! the client may be asked at all.

use core::fmt;
use std::time::Duration;

use crate::replen_permissions::Pattern;

use crate::replen_net::error::NetError;
use crate::replen_net::target::Target;

/// An HTTP method this client can send.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Method {
    /// Read a representation.
    Get,
    /// Read the headers only.
    Head,
    /// Send a body.
    Post,
    /// Replace a representation.
    Put,
    /// Apply a partial modification.
    Patch,
    /// Remove a representation.
    Delete,
}

impl Method {
    /// The method as it is written on the wire.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Get => "GET",
            Self::Head => "HEAD",
            Self::Post => "POST",
            Self::Put => "PUT",
            Self::Patch => "PATCH",
            Self::Delete => "DELETE",
        }
    }

    /// Parse a method name, case-insensitively.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim().to_ascii_uppercase().as_str() {
            "GET" => Some(Self::Get),
            "HEAD" => Some(Self::Head),
            "POST" => Some(Self::Post),
            "PUT" => Some(Self::Put),
            "PATCH" => Some(Self::Patch),
            "DELETE" => Some(Self::Delete),
            _ => None,
        }
    }
}

impl fmt::Display for Method {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// A scheme this client can use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    /// Plaintext. Only for a listener on this machine.
    Http,
    /// TLS, verified against the bundled roots.
    Https,
}

impl Scheme {
    /// The scheme's default port.
    #[must_use]
    pub const fn default_port(self) -> u16 {
        match self {
            Self::Http => 80,
            Self::Https => 443,
        }
    }

    /// The scheme as it is written in a URL.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::Https => "https",
        }
    }
}

/// A host a rule governs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    /// One name, exactly.
    Exact(String),
    /// Every subdomain of a suffix, from `*.example.com`.
    ///
    /// The bare suffix is *not* matched: `*.example.com` governs
    /// `docs.example.com` and `a.b.example.com`, and says nothing about
    /// `example.com`. A rule for both is two rules, because an operator who
    /// wrote one wildcard did not thereby mean the parent.
    Suffix(String),
}

impl HostPattern {
    /// Parse `host` or `*.suffix`.
    ///
    /// # Errors
    ///
    /// [`NetError::Malformed`] for an empty pattern, a bare `*`, a trailing dot,
    /// or anything that is not a hostname: a pattern is a name, never a scheme,
    /// a port or a path.
    pub fn parse(text: &str) -> Result<Self, NetError> {
        let malformed = |reason: &str| NetError::Malformed {
            target: text.to_owned(),
            reason: reason.to_owned(),
        };
        let pattern = text.trim();
        if pattern.is_empty() {
            return Err(malformed("the host pattern is empty"));
        }
        if pattern.contains('/') || pattern.contains(':') || pattern.contains(char::is_whitespace) {
            return Err(malformed(
                "a host pattern is a name: no scheme, no port and no path",
            ));
        }
        if pattern.ends_with('.') {
            return Err(malformed(
                "the host pattern ends with a dot; write it without one",
            ));
        }
        let lower = pattern.to_ascii_lowercase();
        if let Some(suffix) = lower.strip_prefix("*.") {
            if suffix.is_empty() || suffix.contains('*') {
                return Err(malformed("`*.` needs a suffix and no second `*`"));
            }
            return Ok(Self::Suffix(suffix.to_owned()));
        }
        if lower.contains('*') {
            return Err(malformed("a wildcard is only allowed as a leading `*.`"));
        }
        Ok(Self::Exact(lower))
    }

    /// Whether this pattern governs `host`.
    #[must_use]
    pub fn matches(&self, host: &str) -> bool {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        match self {
            Self::Exact(name) => *name == host,
            Self::Suffix(suffix) => host
                .strip_suffix(suffix.as_str())
                .is_some_and(|prefix| prefix.ends_with('.') && prefix.len() > 1),
        }
    }
}

impl fmt::Display for HostPattern {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Exact(name) => formatter.write_str(name),
            Self::Suffix(suffix) => write!(formatter, "*.{suffix}"),
        }
    }
}

/// One entry on the allowlist.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AllowRule {
    host: HostPattern,
    port: Option<u16>,
    path_prefix: Option<String>,
}

impl AllowRule {
    /// A rule for one host or one wildcard suffix.
    ///
    /// # Errors
    ///
    /// Whatever [`HostPattern::parse`] refuses.
    pub fn host(pattern: &str) -> Result<Self, NetError> {
        Ok(Self {
            host: HostPattern::parse(pattern)?,
            port: None,
            path_prefix: None,
        })
    }

    /// Narrow the rule to one port. Without it the scheme's default applies.
    #[must_use]
    pub const fn port(mut self, port: u16) -> Self {
        self.port = Some(port);
        self
    }

    /// Narrow the rule to paths beginning with `prefix`.
    ///
    /// The comparison is slash-aware and query-free, the same predicate the
    /// broker's `Pattern::prefix` uses: `/api` governs `/api` and `/api/v1`,
    /// never `/apiv1`, and a query on the request is not part of the path being
    /// compared. A trailing `/` is removed, so `/api/` and `/api` mean the
    /// same rule; an empty prefix governs every path.
    #[must_use]
    pub fn path_prefix(mut self, prefix: &str) -> Self {
        self.path_prefix = Some(prefix.trim_end_matches('/').to_owned());
        self
    }

    /// The host pattern.
    #[must_use]
    pub const fn pattern(&self) -> &HostPattern {
        &self.host
    }

    /// The port this rule names, if any.
    #[must_use]
    pub const fn allowed_port(&self) -> Option<u16> {
        self.port
    }

    /// The path prefix this rule names, if any.
    #[must_use]
    pub fn allowed_path(&self) -> Option<&str> {
        self.path_prefix.as_deref()
    }
}

impl fmt::Display for AllowRule {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.host)?;
        if let Some(port) = self.port {
            write!(formatter, ":{port}")?;
        }
        if let Some(prefix) = &self.path_prefix {
            write!(formatter, "{prefix}")?;
        }
        Ok(())
    }
}

/// The caps, the allowlist and the deadline one client was built with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Policy {
    rules: Vec<AllowRule>,
    methods: Vec<Method>,
    schemes: Vec<Scheme>,
    max_redirects: usize,
    max_request_bytes: u64,
    max_response_bytes: u64,
    deadline: Duration,
}

/// The default response cap: 8 MiB.
///
/// A documentation page is far under it, and an artifact is a file the caller
/// then reads; the cap exists so a hostile or broken server cannot make the
/// daemon write a disk full.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 8 * 1024 * 1024;

/// The default request cap: 8 MiB, matching the response cap.
///
/// A conversation request carries the system prompt, tool definitions and the
/// whole history; a reasoning model's request routinely passes 64 KiB after a
/// dozen turns. The cap still bounds memory before the body is sent.
pub const DEFAULT_MAX_REQUEST_BYTES: u64 = 8 * 1024 * 1024;

/// The default redirect cap.
pub const DEFAULT_MAX_REDIRECTS: usize = 5;

/// The default deadline for one exchange, redirects included: 30 s.
pub const DEFAULT_DEADLINE: Duration = Duration::from_secs(30);

impl Policy {
    /// A policy that permits nothing.
    ///
    /// The method set is `GET` and `HEAD`, the scheme set is `https`, and the
    /// allowlist is empty: nothing is permitted until a rule is added, and a
    /// client built from this refuses every target with a host refusal that
    /// names it.
    #[must_use]
    pub fn deny_all() -> Self {
        Self {
            rules: Vec::new(),
            methods: vec![Method::Get, Method::Head],
            schemes: vec![Scheme::Https],
            max_redirects: DEFAULT_MAX_REDIRECTS,
            max_request_bytes: DEFAULT_MAX_REQUEST_BYTES,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
            deadline: DEFAULT_DEADLINE,
        }
    }

    /// Add an allowlist rule.
    #[must_use]
    pub fn allow(mut self, rule: AllowRule) -> Self {
        self.rules.push(rule);
        self
    }

    /// Permit a method.
    #[must_use]
    pub fn allow_method(mut self, method: Method) -> Self {
        if !self.methods.contains(&method) {
            self.methods.push(method);
        }
        self
    }

    /// Permit plaintext HTTP.
    ///
    /// For a listener on this machine and nothing else: over a network, a
    /// plaintext request is a request anybody on the path can read and rewrite,
    /// and the answer is a `https` rule rather than this switch.
    #[must_use]
    pub fn allow_http(mut self) -> Self {
        if !self.schemes.contains(&Scheme::Http) {
            self.schemes.push(Scheme::Http);
        }
        self
    }

    /// How many redirects one exchange may follow.
    #[must_use]
    pub const fn with_max_redirects(mut self, limit: usize) -> Self {
        self.max_redirects = limit;
        self
    }

    /// The request body cap, in bytes.
    #[must_use]
    pub const fn with_max_request_bytes(mut self, limit: u64) -> Self {
        self.max_request_bytes = limit;
        self
    }

    /// The response body cap, in bytes.
    #[must_use]
    pub const fn with_max_response_bytes(mut self, limit: u64) -> Self {
        self.max_response_bytes = limit;
        self
    }

    /// The deadline for one exchange, measured from the first byte of the
    /// first request and covering every redirect.
    #[must_use]
    pub const fn with_deadline(mut self, deadline: Duration) -> Self {
        self.deadline = deadline;
        self
    }

    /// The allowlist.
    #[must_use]
    pub fn rules(&self) -> &[AllowRule] {
        &self.rules
    }

    /// The permitted methods.
    #[must_use]
    pub fn methods(&self) -> &[Method] {
        &self.methods
    }

    /// The redirect cap.
    #[must_use]
    pub const fn max_redirects(&self) -> usize {
        self.max_redirects
    }

    /// The request cap.
    #[must_use]
    pub const fn max_request_bytes(&self) -> u64 {
        self.max_request_bytes
    }

    /// The response cap.
    #[must_use]
    pub const fn max_response_bytes(&self) -> u64 {
        self.max_response_bytes
    }

    /// The deadline.
    #[must_use]
    pub const fn deadline(&self) -> Duration {
        self.deadline
    }

    /// Whether a method is permitted.
    #[must_use]
    pub fn allows_method(&self, method: Method) -> bool {
        self.methods.contains(&method)
    }

    /// Whether a scheme is permitted.
    #[must_use]
    pub fn allows_scheme(&self, scheme: &str) -> bool {
        self.schemes
            .iter()
            .any(|allowed| allowed.as_str() == scheme)
    }

    /// Check a target against the whole policy.
    ///
    /// # Errors
    ///
    /// [`NetError::MethodDenied`], [`NetError::SchemeDenied`],
    /// [`NetError::HostDenied`], [`NetError::PortDenied`] or
    /// [`NetError::PathDenied`], whichever check the target fails first.
    pub fn permits(&self, method: Method, target: &Target) -> Result<(), NetError> {
        if !self.allows_method(method) {
            return Err(NetError::MethodDenied {
                method: method.to_string(),
            });
        }
        if !self.allows_scheme(target.scheme()) {
            return Err(NetError::SchemeDenied {
                scheme: target.scheme().to_owned(),
            });
        }
        let candidates: Vec<&AllowRule> = self
            .rules
            .iter()
            .filter(|rule| rule.host.matches(target.host()))
            .collect();
        if candidates.is_empty() {
            return Err(NetError::HostDenied {
                host: target.host().to_owned(),
            });
        }
        let mut closest: Option<NetError> = None;
        for rule in candidates {
            if let Err(refusal) = rule_check(rule, target) {
                closest.get_or_insert(refusal);
                continue;
            }
            return Ok(());
        }
        Err(closest.unwrap_or_else(|| NetError::HostDenied {
            host: target.host().to_owned(),
        }))
    }
}

impl Default for Policy {
    fn default() -> Self {
        Self::deny_all()
    }
}

/// The port and path half of one rule.
fn rule_check(rule: &AllowRule, target: &Target) -> Result<(), NetError> {
    let allowed = rule.port.unwrap_or_else(|| default_port(target.scheme()));
    if allowed != target.port() {
        return Err(NetError::PortDenied {
            host: target.host().to_owned(),
            port: target.port(),
            allowed,
        });
    }
    if let Some(prefix) = &rule.path_prefix
        && !path_under(target.resource().path(), prefix)
    {
        return Err(NetError::PathDenied {
            host: target.host().to_owned(),
            path: target.resource().path().to_owned(),
            prefix: prefix.clone(),
        });
    }
    Ok(())
}

/// Whether `path` is `prefix` itself or a slash-separated descendant of it.
///
/// This is the broker's own predicate, not a second copy of it: the prefix is
/// built with [`Pattern::prefix`] and matched with its `matches`, applied to the
/// query-free resource path. `/api` matches `/api` and `/api/v1`, never
/// `/apiv1`; a raw `starts_with` would let the last one through, which is a
/// wider rule than the one written. The operands differ - the broker matches
/// the full resource text and this matches its path - but the body deciding the
/// boundary is one.
fn path_under(path: &str, prefix: &str) -> bool {
    Pattern::prefix(prefix).matches(path)
}

/// The default port for a scheme name.
fn default_port(scheme: &str) -> u16 {
    match scheme {
        "http" => 80,
        _ => 443,
    }
}

#[cfg(test)]
mod tests {
    use super::{AllowRule, HostPattern, Method, Policy};
    use crate::replen_net::error::NetError;
    use crate::replen_net::target::Target;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    #[test]
    fn an_empty_allowlist_permits_nothing() -> Fallible {
        let policy = Policy::deny_all();
        let target = Target::parse("https://example.com/x")?;
        assert!(matches!(
            policy.permits(Method::Get, &target),
            Err(NetError::HostDenied { .. })
        ));
        Ok(())
    }

    #[test]
    fn a_wildcard_governs_subdomains_and_not_the_bare_suffix() -> Fallible {
        let pattern = HostPattern::parse("*.example.com")?;
        assert!(pattern.matches("docs.example.com"));
        assert!(pattern.matches("a.b.example.com"));
        assert!(!pattern.matches("example.com"));
        assert!(!pattern.matches("notexample.com"));
        assert!(!pattern.matches("example.com.evil.net"));
        Ok(())
    }

    #[test]
    fn a_pattern_refuses_a_scheme_a_port_and_a_bare_star() {
        assert!(HostPattern::parse("https://example.com").is_err());
        assert!(HostPattern::parse("example.com:443").is_err());
        assert!(HostPattern::parse("*").is_err());
        assert!(HostPattern::parse("*.").is_err());
        assert!(HostPattern::parse("").is_err());
        assert!(HostPattern::parse("example.com.").is_err());
    }

    #[test]
    fn http_is_refused_until_it_is_allowed() -> Fallible {
        let rule = AllowRule::host("example.com")?;
        let strict = Policy::deny_all().allow(rule);
        let plain = strict.clone().allow_http();
        let target = Target::parse("http://example.com/x")?;
        assert!(matches!(
            strict.permits(Method::Get, &target),
            Err(NetError::SchemeDenied { ref scheme }) if scheme == "http"
        ));
        assert!(plain.permits(Method::Get, &target).is_ok());
        Ok(())
    }

    #[test]
    fn a_rule_without_a_port_means_the_scheme_default() -> Fallible {
        let policy = Policy::deny_all().allow(AllowRule::host("example.com")?);
        for (url, permitted) in [
            ("https://example.com/x", true),
            ("https://example.com:8443/x", false),
        ] {
            let target = Target::parse(url)?;
            assert_eq!(
                policy.permits(Method::Get, &target).is_ok(),
                permitted,
                "{url}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_path_prefix_narrows_a_rule_and_is_slash_aware() -> Fallible {
        let rule = AllowRule::host("docs.example.com")?.path_prefix("/api/");
        let policy = Policy::deny_all().allow(rule);
        assert_eq!(
            policy.rules()[0].allowed_path(),
            Some("/api"),
            "a trailing slash does not make a second rule"
        );
        for (url, permitted) in [
            ("https://docs.example.com/api", true),
            ("https://docs.example.com/api/pages", true),
            ("https://docs.example.com/apiv1", false),
            ("https://docs.example.com/v2/pages", false),
        ] {
            let target = Target::parse(url)?;
            assert_eq!(
                policy.permits(Method::Get, &target).is_ok(),
                permitted,
                "{url}"
            );
        }
        Ok(())
    }

    #[test]
    fn a_path_prefix_ignores_the_query() -> Fallible {
        let rule = AllowRule::host("docs.example.com")?.path_prefix("/api");
        let policy = Policy::deny_all().allow(rule);
        let allowed = Target::parse("https://docs.example.com/api?token=canary-2f9a1b7c")?;
        assert!(
            policy.permits(Method::Get, &allowed).is_ok(),
            "a query is not part of the path a prefix governs"
        );

        let refused = Target::parse("https://docs.example.com/other?token=canary-2f9a1b7c")?;
        match policy.permits(Method::Get, &refused) {
            Err(NetError::PathDenied { host, path, prefix }) => {
                assert_eq!(host, "docs.example.com");
                assert_eq!(path, "/other", "the refusal names the query-free path");
                assert_eq!(prefix, "/api");
            }
            other => return Err(format!("expected a path refusal, got {other:?}").into()),
        }
        let rendered = match policy.permits(Method::Get, &refused) {
            Err(error) => error.to_string(),
            Ok(()) => String::new(),
        };
        assert!(
            !rendered.contains("canary-2f9a1b7c"),
            "the refusal carries no query token: {rendered}"
        );
        Ok(())
    }

    #[test]
    fn a_method_outside_the_set_is_refused() -> Fallible {
        let policy = Policy::deny_all().allow(AllowRule::host("example.com")?);
        let target = Target::parse("https://example.com/x")?;
        let refused = policy.permits(Method::Post, &target);
        assert!(matches!(refused, Err(NetError::MethodDenied { .. })));
        assert!(
            refused.is_err_and(|error| error.code() == "net.blocked"),
            "a method refusal is a policy refusal"
        );
        Ok(())
    }

    #[test]
    fn two_rules_for_one_host_are_a_union() -> Fallible {
        let read = AllowRule::host("example.com")?;
        let write = AllowRule::host("example.com")?.path_prefix("/upload");
        let policy = Policy::deny_all()
            .allow(read)
            .allow(write)
            .allow_method(Method::Post);
        let target = Target::parse("https://example.com/upload/one")?;
        assert!(policy.permits(Method::Post, &target).is_ok());
        Ok(())
    }
}
