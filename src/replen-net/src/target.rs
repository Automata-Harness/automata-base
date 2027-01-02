//! A request target, parsed once and in the form a permission rule matches.
//!
//! Two things are needed of a target. It has to be resolvable - a redirect's
//! `Location` is a *reference*, so `/latest/meta-data/` has to be joined to the
//! target that produced it before it can be checked - and it has to be the same
//! string a `net.http` rule is matched against, which is
//! [`crate::replen_permissions::NetworkTarget`]'s `scheme://host:port/path` form.
//!
//! So the parse produces both: [`url::Url`] for the join and for the request,
//! and the permission resource for the policy. There is one parse and two views
//! of it, never two parses that could disagree about what the host is - which is
//! exactly how a filter gets bypassed by a spelling one parser normalizes and
//! the other does not.
//!
//! The resource is **query-free**. The query is what the request asks for, not
//! what a rule governs: a rule, an explanation, an audit line and a refusal all
//! quote the resource, and a token in a query must not become any of those. The
//! URL keeps the query, because that is what the transport sends.
//!
//! # What is refused here, before any policy runs
//!
//! - a scheme that is not `http` or `https` (`file://` is the one that matters)
//! - a user or a password in the URL: `https://user:pass@host/` is refused
//!   rather than sent, and refused without echoing the credential
//! - an IPv6 literal, because `replen-permissions` refuses one and a rule that
//!   cannot name a target cannot govern it; a name is written instead
//! - a fragment, which is never sent, so a target that carries one has its
//!   fragment dropped rather than silently forwarded

use std::fmt;

use crate::replen_permissions::NetworkTarget;
use url::Url;

use crate::replen_net::error::NetError;

/// A parsed request target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    url: Url,
    /// The path as the request carries it, query included.
    request_path: String,
    resource: NetworkTarget,
}

impl Target {
    /// Parse an absolute `http` or `https` URL.
    ///
    /// # Errors
    ///
    /// [`NetError::Malformed`] when the URL does not parse, and the refusals
    /// listed in the module note.
    pub fn parse(spec: &str) -> Result<Self, NetError> {
        let malformed = |reason: &str| NetError::Malformed {
            target: refusal_target(spec),
            reason: reason.to_owned(),
        };
        let mut url = Url::parse(spec).map_err(|error| malformed(&error.to_string()))?;
        if url.scheme() != "http" && url.scheme() != "https" {
            return Err(NetError::SchemeDenied {
                scheme: url.scheme().to_owned(),
            });
        }
        let host = url
            .host_str()
            .ok_or_else(|| malformed("it has no host"))?
            .to_owned();
        if !url.username().is_empty() || url.password().is_some() {
            return Err(NetError::UserInfoDenied { host });
        }
        if host.contains(':') {
            return Err(malformed(
                "an IPv6 literal is not supported; write the name that resolves to it",
            ));
        }
        let port = url
            .port_or_known_default()
            .ok_or_else(|| malformed("it has no port and the scheme has no default"))?;
        url.set_fragment(None);
        let mut request_path = url.path().to_owned();
        if let Some(query) = url.query() {
            request_path.push('?');
            request_path.push_str(query);
        }
        let resource = NetworkTarget::parse(&format!(
            "{}://{}:{}{}",
            url.scheme(),
            host,
            port,
            url.path()
        ))
        .map_err(|error| malformed(&error.to_string()))?;
        Ok(Self {
            url,
            request_path,
            resource,
        })
    }

    /// The URL, as the transport dials it.
    #[must_use]
    pub const fn url(&self) -> &Url {
        &self.url
    }

    /// The permission resource: `scheme://host:port/path`, the form a
    /// `net.http` rule is matched against.
    ///
    /// The query is not part of it. This is the one resource form in the tree:
    /// `replen-tools::http` hands it to the broker unchanged, and the client's own
    /// allowlist is checked against it.
    #[must_use]
    pub const fn resource(&self) -> &NetworkTarget {
        &self.resource
    }

    /// The scheme, lowercased.
    #[must_use]
    pub fn scheme(&self) -> &str {
        self.resource.scheme()
    }

    /// The host, lowercased.
    #[must_use]
    pub fn host(&self) -> &str {
        self.resource.host()
    }

    /// The port, explicit or the scheme's default.
    #[must_use]
    pub const fn port(&self) -> u16 {
        self.resource.port()
    }

    /// The path, with its query, as it will be requested.
    ///
    /// This is the wire view, not the permission resource:
    /// [`resource`](Self::resource)'s path never carries the query, because a
    /// query is what the request asks for and not what a rule governs.
    #[must_use]
    pub fn path(&self) -> &str {
        &self.request_path
    }

    /// Resolve a redirect's `Location` against this target.
    ///
    /// The result is a *new* target and not a modification: the caller re-runs
    /// the whole policy on it, which is what makes a redirect a second request
    /// that has to earn its way out rather than a continuation of the first.
    ///
    /// # Errors
    ///
    /// [`NetError::Malformed`] when the reference does not resolve.
    pub fn join(&self, reference: &str) -> Result<Self, NetError> {
        let joined = self
            .url
            .join(reference)
            .map_err(|error| NetError::Malformed {
                target: refusal_target(reference),
                reason: error.to_string(),
            })?;
        Self::parse(joined.as_str())
    }

    /// Whether `other` is the same scheme, host and port.
    ///
    /// A credential is sent to an origin, not to a hostname: a redirect that
    /// changes any of the three is a different party, and the headers that carry
    /// a secret are dropped for it.
    #[must_use]
    pub fn same_origin(&self, other: &Self) -> bool {
        self.scheme() == other.scheme()
            && self.host() == other.host()
            && self.port() == other.port()
    }
}

/// The text a malformed-target refusal may quote.
///
/// A URL that does not parse still carries text a caller or a server chose, and
/// a malformed target is quoted in a refusal. Three parts of a URL can carry a
/// credential without looking like one: the query, the fragment, and the
/// userinfo. All three are removed here, so an unregistered password or token
/// cannot reach a transcript even when no [`crate::replen_secrets::Redactor`] is carried.
/// A token in the remaining path is not removed structurally: it needs the
/// surface's filter, which redacts this field as well.
fn refusal_target(text: &str) -> String {
    let head = text.find(['?', '#']).map_or(text, |index| &text[..index]);
    let Some(start) = authority_start(head) else {
        return head.to_owned();
    };
    let end = head[start..]
        .find('/')
        .map_or(head.len(), |offset| start + offset);
    let Some(at) = head[start..end].rfind('@') else {
        return head.to_owned();
    };
    let mut stripped = String::with_capacity(head.len());
    stripped.push_str(&head[..start]);
    stripped.push_str(&head[start + at + 1..end]);
    stripped.push_str(&head[end..]);
    stripped
}

/// Where the authority of `head` begins, or `None` when it has none.
///
/// The ordinary spelling is `scheme://authority`, but a special scheme forgives
/// a missing slash pair: the URL parser reads `https:/host` and `https:host` as
/// an authority too. A protocol-relative reference starts with `//`. Any other
/// spelling has no authority to strip, so what remains is the path.
fn authority_start(head: &str) -> Option<usize> {
    if let Some(index) = head.find("://") {
        return Some(index + 3);
    }
    if head.starts_with("//") {
        return Some(2);
    }
    let (scheme, rest) = head.split_once(':')?;
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|character| character.is_ascii_alphabetic())
    {
        return None;
    }
    let slashes = rest.len() - rest.trim_start_matches('/').len();
    Some(scheme.len() + 1 + slashes)
}

impl fmt::Display for Target {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.resource)
    }
}

#[cfg(test)]
mod tests {
    use super::Target;
    use crate::replen_net::error::NetError;

    #[test]
    fn a_target_parses_into_a_query_free_permission_resource() {
        let target = Target::parse("https://docs.example.com/guide?page=2");
        assert!(target.is_ok(), "{target:?}");
        if let Ok(target) = target {
            assert_eq!(target.scheme(), "https");
            assert_eq!(target.host(), "docs.example.com");
            assert_eq!(target.port(), 443);
            assert_eq!(
                target.path(),
                "/guide?page=2",
                "the wire view keeps the query the request sends"
            );
            assert_eq!(
                target.resource().to_string(),
                "https://docs.example.com:443/guide",
                "the permission resource never carries the query"
            );
            assert_eq!(target.resource().path(), "/guide");
        }
    }

    #[test]
    fn a_malformed_target_refusal_drops_the_query_and_the_fragment() {
        let refused = Target::parse("https://example.com:bad/x?q=canary-7d6e5f4a#token-0a1b");
        match refused {
            Err(NetError::Malformed { target, .. }) => {
                assert_eq!(
                    target, "https://example.com:bad/x",
                    "the refusal names the target without the query or the fragment"
                );
            }
            other => panic!("expected a malformed refusal, got {other:?}"),
        }
    }

    #[test]
    fn a_malformed_target_refusal_drops_the_userinfo() {
        let refused = Target::parse("https://user:canary-password-123@example.com:bad/x");
        match refused {
            Err(NetError::Malformed { target, .. }) => {
                assert_eq!(
                    target, "https://example.com:bad/x",
                    "the refusal keeps the host and drops the userinfo"
                );
                assert!(!target.contains("canary-password-123"), "{target}");
            }
            other => panic!("expected a malformed refusal, got {other:?}"),
        }
        let rendered = match Target::parse("https://user:canary-password-123@example.com:bad/x") {
            Err(error) => error.to_string(),
            Ok(_) => panic!("a malformed target was parsed"),
        };
        assert!(
            !rendered.contains("canary-password-123"),
            "an unregistered password in the URL is not echoed: {rendered}"
        );
    }

    #[test]
    fn a_malformed_redirect_reference_drops_the_userinfo() {
        let base = Target::parse("https://docs.example.com/start");
        assert!(base.is_ok(), "{base:?}");
        if let Ok(base) = base {
            let refused = base.join("https://user:canary-password-123@docs.example.com:bad/next");
            match refused {
                Err(NetError::Malformed { target, .. }) => {
                    assert_eq!(target, "https://docs.example.com:bad/next");
                    assert!(!target.contains("canary-password-123"), "{target}");
                }
                other => panic!("expected a malformed refusal, got {other:?}"),
            }
            let refused = base.join("//user:canary-password-123@docs.example.com:bad/next");
            match refused {
                Err(NetError::Malformed { target, .. }) => {
                    assert_eq!(
                        target, "//docs.example.com:bad/next",
                        "a protocol-relative Location has an authority too"
                    );
                    assert!(!target.contains("canary-password-123"), "{target}");
                }
                other => panic!("expected a malformed refusal, got {other:?}"),
            }
        }
    }

    #[test]
    fn a_file_url_is_refused_by_name() {
        let refused = Target::parse("file:///etc/passwd");
        assert!(
            matches!(refused, Err(NetError::SchemeDenied { ref scheme }) if scheme == "file"),
            "{refused:?}"
        );
    }

    #[test]
    fn a_user_and_password_in_the_url_are_refused() {
        let refused = Target::parse("https://user:hunter2@example.com/x");
        assert!(
            matches!(refused, Err(NetError::UserInfoDenied { .. })),
            "{refused:?}"
        );
    }

    #[test]
    fn a_relative_location_resolves_against_its_base() {
        let base = Target::parse("https://docs.example.com/guide/page.html");
        assert!(base.is_ok(), "{base:?}");
        if let Ok(base) = base {
            let cases = [
                ("/other", "https://docs.example.com:443/other"),
                ("next.html", "https://docs.example.com:443/guide/next.html"),
                ("//mirror.example.com/x", "https://mirror.example.com:443/x"),
                (
                    "http://plain.example.com/x",
                    "http://plain.example.com:80/x",
                ),
            ];
            for (reference, expected) in cases {
                let joined = base.join(reference);
                assert!(joined.is_ok(), "{reference}: {joined:?}");
                if let Ok(joined) = joined {
                    assert_eq!(joined.to_string(), expected, "{reference}");
                }
            }
        }
    }

    #[test]
    fn a_fragment_is_dropped_rather_than_forwarded() {
        let target = Target::parse("https://example.com/page#section");
        assert!(target.is_ok());
        if let Ok(target) = target {
            assert_eq!(target.url().fragment(), None);
            assert_eq!(target.path(), "/page");
        }
    }

    #[test]
    fn an_origin_is_the_scheme_the_host_and_the_port() {
        let a = Target::parse("https://example.com/a");
        let b = Target::parse("https://example.com/b");
        let c = Target::parse("https://other.example.com/a");
        let d = Target::parse("http://example.com/a");
        assert!(a.is_ok() && b.is_ok() && c.is_ok() && d.is_ok());
        if let (Ok(a), Ok(b), Ok(c), Ok(d)) = (a, b, c, d) {
            assert!(a.same_origin(&b));
            assert!(!a.same_origin(&c));
            assert!(!a.same_origin(&d), "a scheme change is a new origin");
        }
    }
}
