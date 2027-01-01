//! The typed refusals this crate produces.
//!
//! Every refusal names the thing that was refused and the rule that refused it.
//! "Denied" alone teaches nothing, so `NetError::Display` always carries the
//! host, the address, the port, the limit or the class - whichever one made the
//! answer no.
//!
//! # Why the codes are here and not in `replen-errors`
//!
//! `docs/errors.md` owns the closed set and `R2.10` owns the crate that will
//! carry it. Until then each crate spells the codes it can produce, and
//! [`NetError::code`] is the mapping so a caller never branches on a message.
//! Two variants map to `internal.unexpected` rather than to a `net.*` code:
//! a transport failure (a connection reset) and an artifact that could not be
//! written (a full disk) are not in the closed set, and rule 1 of
//! `docs/errors.md` says a code is added to the document first, never quietly in
//! a `match` arm. That is a gap in the document, recorded here rather than
//! papered over.

use core::fmt;
use std::net::IpAddr;
use std::path::PathBuf;

use crate::replen_secrets::Redactor;

use crate::replen_net::ip::IpClass;

/// The code a refusal carries, from the closed set in `docs/errors.md`.
pub const CODE_BLOCKED: &str = "net.blocked";
/// A name that could not be resolved.
pub const CODE_DNS_FAILED: &str = "net.dns_failed";
/// A deadline that ran out.
pub const CODE_TIMEOUT: &str = "net.timeout";
/// A delivered body that carried a registered credential, refused unwritten.
pub const CODE_BODY_REFUSED: &str = "net.body_refused";
/// The catch-all, for the two failures the closed set has no row for yet.
pub const CODE_UNEXPECTED: &str = "internal.unexpected";

/// Why a request was not made, or was not completed.
#[derive(Clone, PartialEq, Eq)]
pub enum NetError {
    /// The network mode is `off`. Nothing was resolved and nothing was sent.
    NetworkOff,
    /// The scheme is not one this client may use.
    SchemeDenied {
        /// The scheme as it was written.
        scheme: String,
    },
    /// The host is not on the allowlist.
    HostDenied {
        /// The host, lowercased.
        host: String,
    },
    /// The port is not the one the rule for this host names.
    PortDenied {
        /// The host, lowercased.
        host: String,
        /// The port that was asked for.
        port: u16,
        /// The port the rule allows.
        allowed: u16,
    },
    /// The path is outside the prefix the rule for this host allows.
    PathDenied {
        /// The host, lowercased.
        host: String,
        /// The path that was asked for, without its query.
        ///
        /// A query is not part of the permission resource, so it cannot appear
        /// here: a token in one must not reach a refusal or a transcript.
        path: String,
        /// The prefix the rule allows.
        prefix: String,
    },
    /// The method is not one this client may use.
    MethodDenied {
        /// The method as it was written.
        method: String,
    },
    /// The target carries a user and a password in the URL.
    UserInfoDenied {
        /// The host, lowercased.
        host: String,
    },
    /// The target does not parse as an HTTP target.
    Malformed {
        /// The target as it was written, with any query, fragment and userinfo
        /// removed. The scheme, host, port and path remain.
        ///
        /// A malformed target is untrusted text, and a query, a fragment or the
        /// userinfo of a URL can carry a credential. [`crate::replen_net::Target::parse`]
        /// and [`crate::replen_net::Target::join`] drop all three before they build this
        /// refusal, so a password in the URL or a query or fragment token
        /// cannot reach a transcript even when no [`Redactor`] is carried. A
        /// token in the remaining path is not removed structurally: it needs
        /// the surface's [`Redactor`], which redacts this field as well.
        target: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A name resolved to an address in a denied range.
    ///
    /// This is the SSRF refusal, and it names both the address and its class,
    /// because "refused" would leave the caller guessing whether the answer was
    /// private, loopback or the metadata endpoint.
    AddressDenied {
        /// The host that resolved.
        host: String,
        /// The address it resolved to.
        address: IpAddr,
        /// What kind of address it is.
        class: IpClass,
    },
    /// Resolution failed.
    DnsFailed {
        /// The host that was asked for.
        host: String,
        /// The resolver's message.
        message: String,
    },
    /// The deadline ran out.
    Timeout {
        /// The host that was being reached.
        host: String,
        /// The deadline that ran out, in milliseconds.
        limit_ms: u64,
    },
    /// The request is larger than the cap.
    RequestTooLarge {
        /// The cap, in bytes.
        limit: u64,
        /// The size that was asked for.
        size: u64,
    },
    /// The response body is larger than the cap.
    ///
    /// The bytes kept so far are left at `path` rather than deleted: they are
    /// evidence of what the server sent, and a cleanup that could fail silently
    /// is worse than a partial file that is named. A body refused on its
    /// *declared* length was never read, so `read` is zero and no file was
    /// created. A body whose kept bytes carry a registered credential, or end
    /// in the beginning of one, is [`NetError::BodyCarriesCredential`] instead,
    /// and that one leaves no file.
    ResponseTooLarge {
        /// The host that answered.
        host: String,
        /// The cap, in bytes.
        limit: u64,
        /// How much had been read when the cap was passed.
        read: u64,
        /// Where the partial body was written.
        path: PathBuf,
    },
    /// The response body carries a registered credential, so it was not
    /// written.
    ///
    /// A body is the payload, not metadata: masking it would corrupt the
    /// response, and `SPEC.md` 7.2 forbids a key in an artifact regardless of
    /// who can open it. So the writer refuses instead of rewriting, and no file
    /// is created - not even an empty one, and not one for the bytes read
    /// before the match, because those bytes are part of the same body.
    ///
    /// The credential is one **registered with this call's filters**, never one
    /// the pattern heuristics merely suspect: a pattern hit on a body would
    /// destroy a legitimate answer, and `R2.14`'s migration left `replen-docs`
    /// sending with a client that registers nothing at all.
    ///
    /// The sentence names the host and nothing else: the matched value is never
    /// printed, and neither is the body around it.
    BodyCarriesCredential {
        /// The host that answered.
        host: String,
    },
    /// More redirects than the policy allows.
    TooManyRedirects {
        /// How many redirects the policy allows.
        limit: usize,
    },
    /// A redirect response carried no `Location`.
    RedirectWithoutLocation {
        /// The status the host answered with.
        status: u16,
        /// The host that answered.
        host: String,
    },
    /// The transport failed. See the module note on its code.
    Transport {
        /// The host that was being reached.
        host: String,
        /// The transport's message.
        message: String,
    },
    /// The response body could not be written. See the module note on its code.
    Artifact {
        /// Where the body was to be written.
        path: PathBuf,
        /// What the filesystem said.
        message: String,
    },
    /// The proxy endpoint in a mode is not loopback.
    ProxyNotLoopback {
        /// The endpoint's host.
        host: String,
    },
    /// A mode string does not parse.
    BadMode {
        /// The text that was given.
        text: String,
    },
}

impl fmt::Debug for NetError {
    /// Renders the refusal through its redacted sentence.
    ///
    /// A derived `Debug` printed every field, and the free-form ones quote what
    /// the refusal was about: a transport's message, a malformed target, a
    /// denied path. Those are the three places a credential reaches an error, so
    /// `format!("{:?}", error)` printed it. The sentence [`fmt::Display`] writes
    /// is already passed through the pattern filter; this keeps the variant name
    /// and the code so a `{:?}` is still diagnosable.
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("NetError")
            .field("variant", &self.variant())
            .field("code", &self.code())
            .field("detail", &format_args!("{self}"))
            .finish()
    }
}

impl NetError {
    /// The variant's name, for a `Debug` that does not print its fields.
    const fn variant(&self) -> &'static str {
        match self {
            Self::NetworkOff => "NetworkOff",
            Self::SchemeDenied { .. } => "SchemeDenied",
            Self::HostDenied { .. } => "HostDenied",
            Self::PortDenied { .. } => "PortDenied",
            Self::PathDenied { .. } => "PathDenied",
            Self::MethodDenied { .. } => "MethodDenied",
            Self::UserInfoDenied { .. } => "UserInfoDenied",
            Self::Malformed { .. } => "Malformed",
            Self::AddressDenied { .. } => "AddressDenied",
            Self::DnsFailed { .. } => "DnsFailed",
            Self::Timeout { .. } => "Timeout",
            Self::RequestTooLarge { .. } => "RequestTooLarge",
            Self::ResponseTooLarge { .. } => "ResponseTooLarge",
            Self::BodyCarriesCredential { .. } => "BodyCarriesCredential",
            Self::TooManyRedirects { .. } => "TooManyRedirects",
            Self::RedirectWithoutLocation { .. } => "RedirectWithoutLocation",
            Self::Transport { .. } => "Transport",
            Self::Artifact { .. } => "Artifact",
            Self::ProxyNotLoopback { .. } => "ProxyNotLoopback",
            Self::BadMode { .. } => "BadMode",
        }
    }

    /// The code from the closed set in `docs/errors.md`.
    #[must_use]
    pub const fn code(&self) -> &'static str {
        match self {
            Self::DnsFailed { .. } => CODE_DNS_FAILED,
            Self::Timeout { .. } => CODE_TIMEOUT,
            Self::BodyCarriesCredential { .. } => CODE_BODY_REFUSED,
            Self::Transport { .. } | Self::Artifact { .. } => CODE_UNEXPECTED,
            Self::NetworkOff
            | Self::SchemeDenied { .. }
            | Self::HostDenied { .. }
            | Self::PortDenied { .. }
            | Self::PathDenied { .. }
            | Self::MethodDenied { .. }
            | Self::UserInfoDenied { .. }
            | Self::Malformed { .. }
            | Self::AddressDenied { .. }
            | Self::RequestTooLarge { .. }
            | Self::ResponseTooLarge { .. }
            | Self::TooManyRedirects { .. }
            | Self::RedirectWithoutLocation { .. }
            | Self::ProxyNotLoopback { .. }
            | Self::BadMode { .. } => CODE_BLOCKED,
        }
    }

    /// Whether the same call, with the same input, may succeed later.
    ///
    /// Derived from the code rather than set by hand, as `docs/errors.md`
    /// requires. A policy refusal is terminal: the input has to change, and a
    /// retry loop around it is a retry storm with no way to end.
    #[must_use]
    pub fn is_retryable(&self) -> bool {
        matches!(self.code(), CODE_DNS_FAILED | CODE_TIMEOUT)
    }

    /// Every string in this refusal, passed through `redactor`.
    ///
    /// [`crate::replen_net::Client`] applies this to everything it returns, so an error that
    /// carries a URL with a token in its query, a header value, or a transport's
    /// message quoting the request cannot reach a caller unredacted.
    #[must_use]
    pub fn redacted(self, redactor: &Redactor) -> Self {
        let text = |value: &str| redactor.redact(value);
        let path = |value: &PathBuf| PathBuf::from(redactor.redact(&value.display().to_string()));
        match self {
            Self::NetworkOff => Self::NetworkOff,
            Self::SchemeDenied { scheme } => Self::SchemeDenied {
                scheme: text(&scheme),
            },
            Self::HostDenied { host } => Self::HostDenied { host: text(&host) },
            Self::PortDenied {
                host,
                port,
                allowed,
            } => Self::PortDenied {
                host: text(&host),
                port,
                allowed,
            },
            Self::PathDenied {
                host,
                path: at,
                prefix,
            } => Self::PathDenied {
                host: text(&host),
                path: text(&at),
                prefix: text(&prefix),
            },
            Self::MethodDenied { method } => Self::MethodDenied {
                method: text(&method),
            },
            Self::UserInfoDenied { host } => Self::UserInfoDenied { host: text(&host) },
            Self::Malformed { target, reason } => Self::Malformed {
                target: text(&target),
                reason: text(&reason),
            },
            Self::AddressDenied {
                host,
                address,
                class,
            } => Self::AddressDenied {
                host: text(&host),
                address,
                class,
            },
            Self::DnsFailed { host, message } => Self::DnsFailed {
                host: text(&host),
                message: text(&message),
            },
            Self::Timeout { host, limit_ms } => Self::Timeout {
                host: text(&host),
                limit_ms,
            },
            Self::RequestTooLarge { limit, size } => Self::RequestTooLarge { limit, size },
            Self::ResponseTooLarge {
                host,
                limit,
                read,
                path: at,
            } => Self::ResponseTooLarge {
                host: text(&host),
                limit,
                read,
                path: path(&at),
            },
            Self::BodyCarriesCredential { host } => {
                Self::BodyCarriesCredential { host: text(&host) }
            }
            Self::TooManyRedirects { limit } => Self::TooManyRedirects { limit },
            Self::RedirectWithoutLocation { status, host } => Self::RedirectWithoutLocation {
                status,
                host: text(&host),
            },
            Self::Transport { host, message } => Self::Transport {
                host: text(&host),
                message: text(&message),
            },
            Self::Artifact { path: at, message } => Self::Artifact {
                path: path(&at),
                message: text(&message),
            },
            Self::ProxyNotLoopback { host } => Self::ProxyNotLoopback { host: text(&host) },
            Self::BadMode { text: value } => Self::BadMode { text: text(&value) },
        }
    }
}

impl fmt::Display for NetError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        let sentence = match self {
            Self::NetworkOff => "the network mode is off, so no request was made".to_owned(),
            Self::SchemeDenied { scheme } => {
                format!("the scheme `{scheme}` is not one this client may use")
            }
            Self::HostDenied { host } => {
                format!("`{host}` is not on the host allowlist")
            }
            Self::PortDenied {
                host,
                port,
                allowed,
            } => format!("port {port} on `{host}` is not allowed; the rule names port {allowed}"),
            Self::PathDenied { host, path, prefix } => {
                format!("`{path}` on `{host}` is outside the allowed prefix `{prefix}`")
            }
            Self::MethodDenied { method } => {
                format!("the method `{method}` is not one this client may use")
            }
            Self::UserInfoDenied { host } => format!(
                "`{host}` carries a user or a password in the URL, which is refused rather \
                 than sent"
            ),
            Self::Malformed { target, reason } => {
                format!("`{target}` is not an HTTP target: {reason}")
            }
            Self::AddressDenied {
                host,
                address,
                class,
            } => format!(
                "`{host}` resolves to {address}, a {class} address, so the request was \
                 refused before it left"
            ),
            Self::DnsFailed { host, message } => {
                format!("`{host}` could not be resolved: {message}")
            }
            Self::Timeout { host, limit_ms } => {
                format!("the {limit_ms} ms deadline for `{host}` ran out")
            }
            Self::RequestTooLarge { limit, size } => {
                format!("the request is {size} bytes and the cap is {limit}; the body was not sent")
            }
            Self::ResponseTooLarge {
                host,
                limit,
                read: 0,
                ..
            } => format!(
                "`{host}` declared more than the {limit} byte cap; no body was read and \
                 nothing was written"
            ),
            Self::ResponseTooLarge {
                host,
                limit,
                read,
                path,
            } => format!(
                "`{host}` sent more than the {limit} byte cap ({read} bytes were read); \
                 the partial body is at {}",
                path.display()
            ),
            Self::BodyCarriesCredential { host } => format!(
                "`{host}` answered with a body that carries a credential registered with \
                 this client, so the body was not written: masking a payload would corrupt \
                 it, and an artifact may not hold a key"
            ),
            Self::TooManyRedirects { limit } => {
                format!("the chain was longer than the {limit} redirects allowed")
            }
            Self::RedirectWithoutLocation { status, host } => {
                format!("`{host}` answered {status} with no Location header")
            }
            Self::Transport { host, message } if host.is_empty() => {
                format!("the HTTP client could not be built: {message}")
            }
            Self::Transport { host, message } => {
                format!("the request to `{host}` failed: {message}")
            }
            Self::Artifact { path, message } => format!(
                "the body could not be written to {}: {message}",
                path.display()
            ),
            Self::ProxyNotLoopback { host } => {
                format!("the proxy `{host}` is not a loopback address")
            }
            Self::BadMode { text } => {
                format!("`{text}` is not a network mode; expected `off`, `on` or `proxy:HOST:PORT`")
            }
        };
        // The second net. The first is `Client`, which redacts with the values
        // this process resolved; a refusal rendered anywhere else still cannot
        // print an `Authorization:` header or a `token=` parameter, because the
        // pattern filter runs on the sentence as it is written.
        formatter.write_str(&crate::replen_secrets::redact(&sentence))
    }
}

impl std::error::Error for NetError {}

#[cfg(test)]
mod tests {
    use super::{
        CODE_BLOCKED, CODE_BODY_REFUSED, CODE_DNS_FAILED, CODE_TIMEOUT, CODE_UNEXPECTED, NetError,
    };
    use crate::replen_net::ip::IpClass;
    use std::net::{IpAddr, Ipv4Addr};

    #[test]
    fn every_code_is_in_the_closed_set() {
        let codes = [
            CODE_BLOCKED,
            CODE_BODY_REFUSED,
            CODE_DNS_FAILED,
            CODE_TIMEOUT,
            CODE_UNEXPECTED,
        ];
        for code in codes {
            assert!(
                code == "net.blocked"
                    || code == "net.body_refused"
                    || code == "net.dns_failed"
                    || code == "net.timeout"
                    || code == "internal.unexpected",
                "{code} is not a code docs/errors.md declares"
            );
        }
    }

    #[test]
    fn a_policy_refusal_is_terminal() {
        let refused = NetError::AddressDenied {
            host: "files.example.com".to_owned(),
            address: IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)),
            class: IpClass::Private,
        };
        assert_eq!(refused.code(), "net.blocked");
        assert!(
            !refused.is_retryable(),
            "a policy refusal must not be retried"
        );
    }

    #[test]
    fn the_display_of_an_address_refusal_names_the_address_and_the_class() {
        let error = NetError::AddressDenied {
            host: "metadata.example.com".to_owned(),
            address: IpAddr::V4(Ipv4Addr::new(169, 254, 169, 254)),
            class: IpClass::Metadata,
        };
        let rendered = error.to_string();
        assert!(rendered.contains("169.254.169.254"), "{rendered}");
        assert!(rendered.contains("metadata"), "{rendered}");
    }

    #[test]
    fn a_body_refusal_is_terminal_and_names_only_the_host() {
        let error = NetError::BodyCarriesCredential {
            host: "docs.example.com".to_owned(),
        };
        assert_eq!(
            error.code(),
            CODE_BODY_REFUSED,
            "the body refusal has its own row: the socket opened and a 200 arrived"
        );
        assert!(
            !error.is_retryable(),
            "the same body would arrive again, so a retry cannot succeed"
        );
        let rendered = error.to_string();
        assert!(rendered.contains("docs.example.com"), "{rendered}");
        assert!(rendered.contains("registered"), "{rendered}");
        assert!(rendered.contains("credential"), "{rendered}");
        assert!(rendered.contains("not written"), "{rendered}");
    }

    #[test]
    fn a_credential_in_a_malformed_target_is_redacted_by_display_alone() {
        // No redactor, no client: this is the path a panic message or a bare
        // `unwrap` would take, and the pattern filter is what covers it.
        let error = NetError::Malformed {
            target: "https://example.com/?access_token=canary-2f9a1b7c".to_owned(),
            reason: "the host is empty".to_owned(),
        };
        let rendered = error.to_string();
        assert!(!rendered.contains("canary-2f9a1b7c"), "{rendered}");
    }
}
