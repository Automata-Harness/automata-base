//! The capability handshake: version, feature flags, client name.
//!
//! The first frame a client sends is `hello`. It carries three things and
//! nothing else: the protocol version it speaks, its feature flags, and who it
//! is. The daemon answers with `welcome`, which carries its own version, its
//! own flags and its identity.
//!
//! Two rules make the handshake worth a round trip:
//!
//! - **A version it does not speak is refused, naming both versions.** A warning
//!   would let a client decode bytes under the wrong rules and fail later, in a
//!   place that says nothing about the version. The handshake is symmetric, so
//!   the check is too: [`crate::replen_core::Version::check_peer`] accepts the same major
//!   and the same minor, and refuses a minor either way. A peer that writes back
//!   is not a file: an older peer would receive a member its decoder refuses,
//!   and the frame would report `protocol.unknown_field` instead of the version.
//! - **Features are negotiated, not assumed.** The daemon advertises what it
//!   supports; the client advertises what it understands; the effective set is
//!   the intersection. A flag a newer peer invented is ignored rather than
//!   fatal, because that is the only way a flag can ever be added.

use std::collections::BTreeSet;

use crate::replen_core::{Surface, Version};
use serde::{Deserialize, Serialize};

/// The feature flags this build understands.
///
/// They are plain strings on the wire on purpose: a flag set is an open set,
/// and a closed enum would refuse a peer that knows a flag this build does not.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct FeatureSet(BTreeSet<String>);

impl FeatureSet {
    /// Resume an event stream from a cursor.
    pub const EVENT_CURSOR: &'static str = "event.cursor";
    /// Subscribe to a subset of sessions.
    pub const EVENT_FILTER: &'static str = "event.filter";
    /// Carry several sessions over one connection.
    pub const SESSION_MULTIPLEX: &'static str = "session.multiplex";

    /// An empty set.
    #[must_use]
    pub const fn new() -> Self {
        Self(BTreeSet::new())
    }

    /// The flags this build implements, and therefore advertises.
    #[must_use]
    pub fn server() -> Self {
        let mut set = Self::new();
        set.insert(Self::EVENT_CURSOR);
        set.insert(Self::EVENT_FILTER);
        set.insert(Self::SESSION_MULTIPLEX);
        set
    }

    /// Add a flag.
    pub fn insert(&mut self, flag: impl Into<String>) {
        self.0.insert(flag.into());
    }

    /// Whether the set carries a flag.
    #[must_use]
    pub fn contains(&self, flag: &str) -> bool {
        self.0.contains(flag)
    }

    /// The flags, in a stable order.
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        self.0.iter().map(String::as_str)
    }

    /// How many flags there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Whether there are no flags at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// The flags both sides know: what the connection may actually use.
    #[must_use]
    pub fn negotiated(client: &Self, server: &Self) -> Self {
        Self(client.0.intersection(&server.0).cloned().collect())
    }
}

impl Serialize for FeatureSet {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter())
    }
}

impl<'de> Deserialize<'de> for FeatureSet {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let flags = Vec::<String>::deserialize(deserializer)?;
        Ok(Self(flags.into_iter().collect()))
    }
}

impl FromIterator<String> for FeatureSet {
    fn from_iter<I: IntoIterator<Item = String>>(iter: I) -> Self {
        Self(iter.into_iter().collect())
    }
}

/// Who the client is.
///
/// `surface` is the one member the daemon branches on: plugin applicability is
/// filtered by it. It is a declaration of which client surface is connected,
/// never a permission grant.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientInfo {
    /// A short name such as `replen-tui` or `ai-manager`.
    pub name: String,
    /// The client's own version, if it has one. Not the protocol version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    /// The client surface (tui, web or gui), when the client announces one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface: Option<Surface>,
}

impl ClientInfo {
    /// Build a client identity without a surface.
    #[must_use]
    pub fn new(name: impl Into<String>, version: Option<String>) -> Self {
        Self {
            name: name.into(),
            version,
            surface: None,
        }
    }

    /// Build a client identity announcing its surface.
    #[must_use]
    pub const fn with_surface(mut self, surface: Surface) -> Self {
        self.surface = Some(surface);
        self
    }

    /// The announced surface, if any.
    #[must_use]
    pub const fn surface(&self) -> Option<Surface> {
        self.surface
    }
}

/// Who the daemon is.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServerIdentity {
    /// The server's name, normally `replend`.
    pub name: String,
    /// The server build's version. Not the protocol version.
    pub version: String,
}

impl ServerIdentity {
    /// Build a server identity.
    #[must_use]
    pub fn new(name: impl Into<String>, version: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            version: version.into(),
        }
    }
}

/// The first frame a client sends.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    /// The protocol version the client speaks.
    pub protocol: Version,
    /// Who the client is.
    pub client: ClientInfo,
    /// What the client understands.
    #[serde(default)]
    pub features: FeatureSet,
    /// Bearer token for an authenticated remote connection.
    ///
    /// Local Unix-socket clients omit it and are identified by the peer-UID
    /// check on the socket. A remote listener requires it and never accepts an
    /// unauthenticated handshake.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
}

impl Hello {
    /// The members `params` may carry.
    pub const FIELDS: &'static [&'static str] = &["protocol", "client", "features", "auth"];

    /// Build a hello without a bearer token.
    #[must_use]
    pub const fn new(protocol: Version, client: ClientInfo, features: FeatureSet) -> Self {
        Self {
            protocol,
            client,
            features,
            auth: None,
        }
    }

    /// Carry a bearer token (or one-time pairing code) in this hello.
    #[must_use]
    pub fn with_auth(mut self, token: impl Into<String>) -> Self {
        self.auth = Some(token.into());
        self
    }
}

/// The daemon's answer to a [`Hello`].
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Welcome {
    /// The protocol version the daemon speaks.
    pub protocol: Version,
    /// Who the daemon is.
    pub server: ServerIdentity,
    /// What the daemon supports.
    pub features: FeatureSet,
    /// A durable bearer token issued when a one-time pairing code was accepted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth_token: Option<String>,
}

impl Welcome {
    /// The members of the result object.
    pub const FIELDS: &'static [&'static str] = &["protocol", "server", "features", "auth_token"];

    /// Build a welcome.
    #[must_use]
    pub const fn new(protocol: Version, server: ServerIdentity, features: FeatureSet) -> Self {
        Self {
            protocol,
            server,
            features,
            auth_token: None,
        }
    }

    /// Include the durable token issued by a pairing exchange.
    #[must_use]
    pub fn with_auth_token(mut self, token: Option<String>) -> Self {
        self.auth_token = token;
        self
    }

    /// The flags this connection may actually use.
    #[must_use]
    pub fn negotiated(&self, client: &FeatureSet) -> FeatureSet {
        FeatureSet::negotiated(client, &self.features)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_proto::error::Refusal;

    #[test]
    fn a_client_announces_its_surface_and_an_unknown_one_is_refused()
    -> Result<(), serde_json::Error> {
        let hello: Hello = serde_json::from_str(
            r#"{"protocol":"1.0","client":{"name":"replen-tui","surface":"tui"},"features":[]}"#,
        )?;
        assert_eq!(hello.client.surface(), Some(Surface::Tui));
        let old: Hello =
            serde_json::from_str(r#"{"protocol":"1.0","client":{"name":"old"},"features":[]}"#)?;
        assert_eq!(old.client.surface(), None);
        assert!(
            serde_json::from_str::<Hello>(
                r#"{"protocol":"1.0","client":{"name":"x","surface":"cli"},"features":[]}"#
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn negotiation_is_the_intersection() {
        let mut client = FeatureSet::new();
        client.insert(FeatureSet::EVENT_CURSOR);
        client.insert("something.invented.later");
        let negotiated = FeatureSet::negotiated(&client, &FeatureSet::server());
        assert!(negotiated.contains(FeatureSet::EVENT_CURSOR));
        assert!(
            !negotiated.contains("something.invented.later"),
            "the server must not claim a flag it does not implement"
        );
        assert!(!negotiated.contains(FeatureSet::SESSION_MULTIPLEX));
    }

    #[test]
    fn an_invented_flag_does_not_break_the_handshake() -> Result<(), serde_json::Error> {
        let text = format!(
            r#"{{
            "protocol": "{protocol}",
            "client": {{"name": "future-client", "version": "9.9"}},
            "features": ["event.cursor", "teleport"]
        }}"#,
            protocol = crate::replen_core::PROTOCOL,
        );
        let hello: Hello = serde_json::from_str(&text)?;
        assert_eq!(hello.features.len(), 2);
        assert_eq!(hello.client.name, "future-client");
        let welcome = Welcome::new(
            crate::replen_core::PROTOCOL,
            ServerIdentity::new("replend", "0.1.0"),
            FeatureSet::server(),
        );
        assert!(
            welcome
                .negotiated(&hello.features)
                .contains(FeatureSet::EVENT_CURSOR)
        );
        Ok(())
    }

    #[test]
    fn a_hello_round_trips_and_refuses_an_unknown_member() -> Result<(), serde_json::Error> {
        let hello = Hello::new(
            crate::replen_core::PROTOCOL,
            ClientInfo::new("replen-tui", Some("0.1.0".to_owned())),
            FeatureSet::server(),
        );
        let text = serde_json::to_string(&hello)?;
        let parsed: Hello = serde_json::from_str(&text)?;
        assert_eq!(parsed, hello);

        let extra = format!(
            r#"{{"protocol":"{protocol}","client":{{"name":"x"}},"features":[],"model":"gpt"}}"#,
            protocol = crate::replen_core::PROTOCOL,
        );
        let refused = serde_json::from_str::<Hello>(&extra);
        assert!(refused.is_err(), "an unknown member must be refused");
        Ok(())
    }

    #[test]
    fn a_version_the_build_cannot_read_is_a_typed_refusal() {
        let hello = Hello::new(
            Version::new(2, 0),
            ClientInfo::new("replen-tui", None),
            FeatureSet::new(),
        );
        let refusal = match hello.protocol.check_peer(crate::replen_core::PROTOCOL) {
            Ok(()) => Refusal::internal("the check was expected to fail"),
            Err(mismatch) => Refusal::version_mismatch(mismatch),
        };
        assert_eq!(
            refusal.code,
            crate::replen_proto::error::Code::VersionMismatch
        );
        assert!(refusal.message.contains("2.0"));
        assert!(
            refusal
                .message
                .contains(crate::replen_core::PROTOCOL.to_string().as_str())
        );
    }

    #[test]
    fn a_peer_on_another_minor_is_refused_in_both_directions() {
        let Some(behind_minor) = crate::replen_core::PROTOCOL.minor().checked_sub(1) else {
            panic!("the protocol must have a minor below it for this test");
        };
        for minor in [behind_minor, crate::replen_core::PROTOCOL.minor() + 1] {
            let hello = Hello::new(
                Version::new(crate::replen_core::PROTOCOL.major(), minor),
                ClientInfo::new("replen-tui", None),
                FeatureSet::new(),
            );
            assert!(
                hello
                    .protocol
                    .check_peer(crate::replen_core::PROTOCOL)
                    .is_err(),
                "minor {minor} must be refused beside {}",
                crate::replen_core::PROTOCOL
            );
        }
    }
}
