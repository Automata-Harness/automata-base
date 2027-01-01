//! Where a remote server's credential comes from, and the type that cannot hold one.
//!
//! `SPEC.md` 7.2 and R2.19 fix the rule for every credential this tree sends: it
//! is resolved from a source at the moment of use, it never prints, and it
//! reaches no log, no event, no artifact, no error and no configuration file.
//! R2.19 added the transport half for providers, where the resolved value goes to
//! `crate::replen_net::Client::with_credential` so the client's redactor knows it; this
//! module is the MCP client's half of the same rule.
//!
//! # Two types, and the difference is the whole point
//!
//! - [`Credential`] is what a server's configuration carries: the **key** in the
//!   broker, and nothing else. It serializes as that key, so a configuration file
//!   round-trips through it and a token cannot be written into one.
//! - [`Secret`] is what the broker returns: the value. It has no `Serialize` and
//!   no `Display`, its `Debug` prints a marker, the only way out is
//!   [`Secret::expose`] - which the HTTP transport calls at exactly one place, to
//!   build one header - and its buffer is overwritten when it is dropped.
//!   `grep expose` is a starting point for that audit, not the whole of it: once
//!   the value is a [`HeaderValue`](crate::replen_mcp::HeaderValue), it is read through
//!   `HeaderValue::as_str` or its `AsRef<str>` impl, and a **third** path reads
//!   it through the same `AsRef<str>` inside `ExchangeRequest::header`, whose
//!   helper calls `value.as_ref()` on the stored value. So the audit is
//!   `grep -e expose -e as_str -e 'value.as_ref()'` over this crate, and a
//!   fourth read path is expected to extend it rather than slip past it.
//!
//! # What this seam does
//!
//! It **redacts**: a value cannot be printed, serialized or formatted, so the
//! five leak surfaces R2.19 audited - a log, an event, an artifact, an error and
//! the TUI - cannot receive one by accident.
//!
//! It **zeroizes**: `SPEC.md` 7.2 requires it, and [`Secret`] is a
//! [`zeroize::Zeroizing`] buffer, so a value is overwritten when the last owner
//! of it drops. The header the transport builds is a
//! [`HeaderValue`](crate::replen_mcp::HeaderValue) for the same reason, and the `format!`
//! that spells `Bearer` is moved into it rather than copied, so **this crate**
//! creates no plain `String` of the credential between the broker and the
//! exchange.
//!
//! One copy does survive, and it is stated rather than hidden: the value is
//! copied into `crate::replen_net::Headers` when the adapter builds the client's request,
//! and that crate's header table is a plain `String`. It is the boundary's own
//! wire form, exactly as `replen-provider` says of its header line. That copy is
//! redaction-safe - `replen-net` prints no value - and not zeroization-safe:
//! nothing overwrites it. Closing it means a zeroizing header type inside
//! `replen-net`, which is a change to that crate.
//!
//! An earlier draft of this paragraph said the value "is held in a type that
//! zeroizes" when it was not, and a false claim about a credential is worse than
//! an absent one: it is the same defect class R2.16 was filed about.
//!
//! # A credential that cannot be resolved is a refusal
//!
//! R2.19's rule, applied here: a server that declares a credential and cannot
//! resolve it is [`crate::replen_mcp::McpError::SecretMissing`] naming the key, not an
//! unauthenticated request. A request without its credential is a request the
//! server answers 401 to, and a 401 is indistinguishable in a log from a
//! credential that was wrong.

use core::fmt;

use serde::{Deserialize, Serialize};
use zeroize::{Zeroize as _, Zeroizing};

/// The name of a credential, in the broker's namespace.
///
/// This is the only credential-shaped value a configuration may hold. Its
/// `Serialize` form is the key, so writing a server's configuration cannot write
/// a token.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Credential {
    key: String,
}

impl Credential {
    /// A credential named by its broker key, for example `mcp.obsidian`.
    #[must_use]
    pub fn new(key: impl Into<String>) -> Self {
        Self { key: key.into() }
    }

    /// The broker key.
    #[must_use]
    pub fn key(&self) -> &str {
        &self.key
    }
}

impl fmt::Display for Credential {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key)
    }
}

/// A resolved secret value.
///
/// Deliberately not `Serialize`, not `Display`, and not `Clone`: a value that
/// could be copied into a log by a `format!` or a `serde_json::to_string` is a
/// value that eventually will be. The single exit is [`Secret::expose`].
///
/// The buffer is a [`Zeroizing`] `String`, so it is overwritten when the value is
/// dropped: `SPEC.md` 7.2 requires that, and a hand-written `Drop` with a
/// volatile write is `unsafe_code = "forbid"`. What the test in this module
/// proves is the **type** - that the buffer is the zeroizing one - and that
/// calling [`zeroize::Zeroize::zeroize`] on it empties the value. It does not
/// prove anything about the freed allocation after the drop, which a test in
/// this process cannot read.
pub struct Secret(Zeroizing<String>);

impl Secret {
    /// Wrap a value the broker resolved.
    ///
    /// An `&str` is copied once, into the zeroizing buffer; a `String` is moved
    /// into it, so the allocation the caller already had is the one that is
    /// overwritten later rather than a second one beside it.
    #[must_use]
    pub fn new(value: impl Into<String>) -> Self {
        Self(Zeroizing::new(value.into()))
    }

    /// The value, for the one place that writes it into a header.
    #[must_use]
    pub fn expose(&self) -> &str {
        self.0.as_str()
    }
}

impl zeroize::Zeroize for Secret {
    /// Overwrite the value now, rather than waiting for the drop.
    fn zeroize(&mut self) {
        zeroize_buffer(&mut self.0);
    }
}

/// Overwrite a buffer that is known to be a [`Zeroizing`] one.
///
/// The signature is the point. `String` implements [`zeroize::Zeroize`] as well,
/// so `fn zeroize<T: Zeroize>(value: &mut T)` would accept a plain `String`
/// field and prove nothing about the buffer's type. Naming [`Zeroizing`] here is
/// what makes "the buffer is a zeroizing one" a property the compiler checks:
/// [`Secret`] and [`HeaderValue`](crate::replen_mcp::HeaderValue) spell their `Zeroize` impl
/// through this function, and the test in this module asserts the trait on both
/// types.
pub(crate) fn zeroize_buffer<Z: zeroize::Zeroize>(buffer: &mut Zeroizing<Z>) {
    buffer.zeroize();
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

/// Why a broker could not answer.
#[derive(Debug)]
pub enum SecretRefusal {
    /// The broker holds no value under that key.
    Missing {
        /// The key.
        key: String,
    },
    /// The broker holds the value and could not read it.
    Unreadable {
        /// The key.
        key: String,
        /// The source's reason, which must not quote the value.
        reason: String,
    },
}

impl fmt::Display for SecretRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Missing { key } => write!(f, "no source holds `{key}`"),
            Self::Unreadable { key, reason } => write!(f, "`{key}` could not be read: {reason}"),
        }
    }
}

/// The secret broker, as this crate asks it.
///
/// The implementation is [`SecretStore`], which is `replen-secrets`' resolver behind
/// one of its sources (the OS keyring, the `0600` credential file, an
/// environment variable named by the entry). The trait stays because a test
/// answers it with a value and a caller may answer it with something else, but
/// the shipped adapter is one type and one `match`.
pub trait SecretBroker: Send + Sync {
    /// Resolve one key.
    ///
    /// # Errors
    ///
    /// Returns [`SecretRefusal`] when the key is not held, or is held and
    /// unreadable.
    fn resolve(&self, key: &str) -> Result<Secret, SecretRefusal>;
}

/// A broker that holds nothing, so every declared credential is missing.
///
/// It exists so that "no broker" has a value that is not "no check": an HTTP
/// transport built with it and given a credential refuses to send, which is the
/// behaviour a caller who forgot to wire the broker needs to see.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSecrets;

impl SecretBroker for NoSecrets {
    fn resolve(&self, key: &str) -> Result<Secret, SecretRefusal> {
        Err(SecretRefusal::Missing {
            key: key.to_owned(),
        })
    }
}

/// The real broker: an `replen-secrets` resolver, asked for one key.
///
/// A server's configuration holds a [`Credential`] - a broker key, and nothing
/// else - and the transport resolves it per request. This type is that
/// resolution: the key is a provider name in the credentials file or in the OS
/// keyring, resolved by `replen_secrets`' own order.
///
/// The key is handed to [`crate::replen_secrets::ProviderEntry::new`], which declares
/// **no** environment variable. That is deliberate: the tree's rule is that an
/// environment variable is declared and never guessed, so a server whose
/// credential lives in one needs an entry that names it, and naming it is the
/// MCP configuration's job, not this adapter's. A key that resolves to nothing
/// is [`SecretRefusal::Missing`], which is a refusal and never an
/// unauthenticated request.
///
/// # Why a newtype, when `Exchange` needed none
///
/// `crate::replen_secrets::Broker` already has an **inherent** `resolve(&ProviderEntry)`.
/// A bare `impl SecretBroker for Broker` compiles, and then every caller's
/// `broker.resolve("mcp.notes")` fails to type-check: inherent methods are
/// probed before trait ones, so the inherent signature is the one the call is
/// matched against, and the trait's `&str` form is never reached. A caller would
/// have to spell `SecretBroker::resolve(&broker, key)` at every site, which is a
/// name this type exists to avoid. It was checked rather than assumed: the bare
/// impl with a `broker.resolve("k")` call beside it is `expected
/// &ProviderEntry, found &str`.
///
/// # The value, and the copy this type makes
///
/// [`crate::replen_secrets::Secret`] zeroizes its buffer. The [`Secret`] this type returns
/// is a second buffer, and it zeroizes too - that is the whole of [`Secret`]'s
/// job. The one `&str` in between is a borrow of the resolved value, not a
/// copy.
#[derive(Debug)]
pub struct SecretStore {
    resolver: crate::replen_secrets::Broker,
}

impl SecretStore {
    /// A store over an `replen-secrets` resolver.
    #[must_use]
    pub const fn new(resolver: crate::replen_secrets::Broker) -> Self {
        Self { resolver }
    }

    /// A store over the production wiring: the OS keyring, the `0600` credentials
    /// file, and no environment variable.
    #[must_use]
    pub fn production() -> Self {
        Self::new(crate::replen_secrets::Broker::new())
    }
}

impl SecretBroker for SecretStore {
    fn resolve(&self, key: &str) -> Result<Secret, SecretRefusal> {
        match self
            .resolver
            .resolve(&crate::replen_secrets::ProviderEntry::new(key))
        {
            Ok(resolved) => Ok(Secret::new(resolved.expose())),
            // The distinction the client branches on: "no source holds this key"
            // is a configuration a person fixes, and "a source holds it and could
            // not read it" is a machine to look at. Both name the key and neither
            // can carry a value.
            Err(
                crate::replen_secrets::SecretError::Missing { .. }
                | crate::replen_secrets::SecretError::Empty { .. },
            ) => Err(SecretRefusal::Missing {
                key: key.to_owned(),
            }),
            Err(error) => Err(SecretRefusal::Unreadable {
                key: key.to_owned(),
                reason: error.to_string(),
            }),
        }
    }
}

#[cfg(test)]
mod tests {
    use zeroize::Zeroize as _;

    use super::{Credential, NoSecrets, Secret, SecretBroker};

    /// The one guarantee this seam has: the value never prints.
    ///
    /// It is asserted here rather than only in the transport's test, because
    /// the claim belongs to the type. The `{:?}` and `{:#?}` forms are both
    /// checked, and so is a value that would be visible in a panic message.
    #[test]
    fn a_secret_never_prints_its_value() {
        let secret = Secret::new("tok-canary-value");
        let debug = format!("{secret:?}");
        let pretty = format!("{secret:#?}");
        assert_eq!(debug, "Secret(<redacted>)");
        assert_eq!(pretty, "Secret(<redacted>)");
        assert!(!debug.contains("canary"));
        assert!(!pretty.contains("canary"));
        // The value is reachable only through the one accessor.
        assert_eq!(secret.expose(), "tok-canary-value");
    }

    /// A configuration holds the key and cannot hold a value.
    #[test]
    fn a_credential_serializes_as_its_key_and_nothing_else() -> Result<(), serde_json::Error> {
        let text = serde_json::to_string(&Credential::new("mcp.notes"))?;
        assert_eq!(text, r#"{"key":"mcp.notes"}"#);
        Ok(())
    }

    /// Both types are zeroizing ones, and this is the assertion that says so.
    ///
    /// It proves the **type**: [`Secret`] and [`crate::replen_mcp::HeaderValue`] implement
    /// [`zeroize::Zeroize`], and their impls spell the buffer as
    /// [`zeroize::Zeroizing`] through [`super::zeroize_buffer`], so the mutation
    /// that matters - replacing the buffer with a plain `String` in either type -
    /// stops the crate compiling instead of leaving a green suite that proves
    /// nothing.
    ///
    /// It also proves the impl **overwrites** rather than merely existing. An
    /// empty `fn zeroize` body satisfies the two assertions above and leaves the
    /// value in place, so each value is read back after the call: `zeroize()`
    /// then `expose()` is `""`, and so is `zeroize()` then `as_str()`. Reading
    /// the buffer while its owner is alive is a safe observation, and it is the
    /// one this test can make; it says nothing about the freed allocation after
    /// the drop, which no test in this process can read.
    #[test]
    fn a_secret_and_a_header_value_zeroize() {
        fn assert_zeroize<T: zeroize::Zeroize>() {}
        assert_zeroize::<Secret>();
        assert_zeroize::<crate::replen_mcp::HeaderValue>();

        let mut secret = Secret::new("tok-canary-value");
        secret.zeroize();
        assert_eq!(secret.expose(), "");

        let mut header = crate::replen_mcp::HeaderValue::new("Bearer tok-canary-value");
        header.zeroize();
        assert_eq!(header.as_str(), "");
    }

    /// The empty broker refuses every key by name, which is what makes a
    /// forgotten broker a refusal rather than an unauthenticated request.
    #[test]
    fn the_empty_broker_names_the_key_it_could_not_resolve() {
        let Err(error) = NoSecrets.resolve("mcp.notes") else {
            panic!("the empty broker resolved a key");
        };
        assert!(error.to_string().contains("mcp.notes"), "{error}");
    }
}
