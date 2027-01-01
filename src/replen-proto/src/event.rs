//! The event envelope and the subscription filter.
//!
//! Every pushed notification is named `event` and carries this envelope:
//!
//! ```json
//! {"jsonrpc":"2.0","method":"event",
//!  "params":{"seq":42,"session":"sess_...","kind":"turn.delta","data":{}}}
//! ```
//!
//! Three decisions are worth stating because each one is a place where a
//! protocol usually rots:
//!
//! - **`seq` is the cursor and it is assigned here, by the hub.** Not by the
//!   producer, not by the client: a client resumes by sending the last `seq` it
//!   saw, and the only way that is exact is if one place assigns the numbers.
//! - **`kind` is an open string, not an enum.** The event vocabulary belongs to
//!   the daemon (`replen-events`); a client that meets a kind it does not know
//!   ignores it, which is the only way a kind can ever be added.
//! - **`data` is opaque here.** The protocol says what a stream is, not what a
//!   turn delta looks like. That is also why no provider field can leak into
//!   the protocol: a provider detail is a `data` member, and `data` is the
//!   daemon's.

use crate::replen_core::SessionId;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::replen_proto::error::Refusal;

/// The notification name every pushed event uses.
pub const EVENT_METHOD: &str = "event";

/// The `display` data member that records who produced a fact.
///
/// It sits in the **outer** display wrapper, beside `kind` and `data`, where
/// only the daemon can set it: the turn relay stamps a cell's fact with
/// [`CELL_ORIGIN`], and the daemon's own facts carry [`DAEMON_ORIGIN`]. The
/// TUI discards any `origin` inside the inner fact and projects the outer
/// value, so a cell cannot claim the daemon's provenance.
pub const ORIGIN: &str = "origin";

/// The [`ORIGIN`] value a fact published by the daemon itself carries.
pub const DAEMON_ORIGIN: &str = "daemon";

/// The [`ORIGIN`] value the turn relay stamps on a cell's display fact.
pub const CELL_ORIGIN: &str = "cell";

/// One event as a client sees it.
#[derive(Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventEnvelope {
    /// The cursor: strictly increasing, assigned by the hub, never reused.
    pub seq: u64,
    /// The session the event belongs to, absent for a workspace-level event.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The event kind, from the daemon's open vocabulary.
    pub kind: String,
    /// The payload. Owned by the daemon, opaque to the protocol.
    #[serde(default)]
    pub data: Value,
}

impl EventEnvelope {
    /// Whether this event belongs to a named session.
    #[must_use]
    pub fn is_for(&self, session: SessionId) -> bool {
        self.session == Some(session)
    }
}

/// An event a producer hands to the hub, before the hub assigns its cursor.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PendingEvent {
    session: Option<SessionId>,
    kind: String,
    data: Value,
}

impl PendingEvent {
    /// A workspace-level event, belonging to no session.
    #[must_use]
    pub fn workspace(kind: impl Into<String>) -> Self {
        Self {
            session: None,
            kind: kind.into(),
            data: Value::Null,
        }
    }

    /// An event in a session.
    #[must_use]
    pub fn session(session: SessionId, kind: impl Into<String>) -> Self {
        Self {
            session: Some(session),
            kind: kind.into(),
            data: Value::Null,
        }
    }

    /// Attach the payload.
    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = data;
        self
    }

    /// The session, when the event belongs to one.
    #[must_use]
    pub const fn session_id(&self) -> Option<SessionId> {
        self.session
    }

    /// The kind.
    #[must_use]
    pub fn kind(&self) -> &str {
        &self.kind
    }

    /// The payload.
    #[must_use]
    pub const fn data(&self) -> &Value {
        &self.data
    }

    /// Consume the event into its session, kind and payload without cloning
    /// the payload into the envelope the hub stores.
    #[must_use]
    pub fn into_parts(self) -> (Option<SessionId>, String, Value) {
        (self.session, self.kind, self.data)
    }

    /// Whether the event carries a usable kind.
    ///
    /// A kind is a dotted lowercase name, so that a client can group by prefix
    /// and a log can be filtered with a grep. An empty kind, or one with a
    /// space in it, is a producer bug the hub refuses rather than forwards.
    #[must_use]
    pub fn has_well_formed_kind(&self) -> bool {
        !self.kind.is_empty()
            && self.kind.len() <= 64
            && self.kind.is_ascii()
            && self.kind.bytes().all(|byte| {
                byte.is_ascii_lowercase()
                    || byte.is_ascii_digit()
                    || byte == b'.'
                    || byte == b'_'
                    || byte == b'-'
            })
    }
}

/// Which events a subscription wants.
///
/// `None` means every event, including workspace-level ones. `Some(list)` means
/// only events in those sessions: a client that asked for one session does not
/// want another session's traffic, and a workspace-level event has no session
/// to match.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct SubscriptionFilter {
    sessions: Option<Vec<SessionId>>,
}

impl SubscriptionFilter {
    /// Every event.
    #[must_use]
    pub const fn all() -> Self {
        Self { sessions: None }
    }

    /// Only the named sessions.
    ///
    /// An empty list is refused: it would match nothing, and a subscription
    /// that can never deliver is a client bug, not a silent stream.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal`] with [`crate::replen_proto::error::Code::InvalidParams`] when
    /// `sessions` is empty.
    pub fn sessions(sessions: Vec<SessionId>) -> Result<Self, Refusal> {
        if sessions.is_empty() {
            return Err(Refusal::invalid_params(
                "`sessions` is empty and would match nothing: omit it to receive every session",
            ));
        }
        Ok(Self {
            sessions: Some(sessions),
        })
    }

    /// The sessions this filter keeps, when it is filtered.
    #[must_use]
    pub fn session_list(&self) -> Option<&[SessionId]> {
        self.sessions.as_deref()
    }

    /// Whether an event passes the filter.
    #[must_use]
    pub fn matches(&self, event: &EventEnvelope) -> bool {
        self.sessions.as_ref().is_none_or(|sessions| {
            event
                .session
                .is_some_and(|session| sessions.contains(&session))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_envelope_round_trips_with_and_without_a_session() -> Result<(), serde_json::Error> {
        let session = SessionId::generate();
        let in_session = EventEnvelope {
            seq: 7,
            session: Some(session),
            kind: "turn.delta".to_owned(),
            data: serde_json::json!({"text": "hello"}),
        };
        let text = serde_json::to_string(&in_session)?;
        assert!(text.contains(r#""seq":7"#), "{text}");
        assert_eq!(serde_json::from_str::<EventEnvelope>(&text)?, in_session);

        let workspace = EventEnvelope {
            seq: 8,
            session: None,
            kind: "daemon.ready".to_owned(),
            data: Value::Null,
        };
        let text = serde_json::to_string(&workspace)?;
        assert!(
            !text.contains("session"),
            "the absent session is absent: {text}"
        );
        assert_eq!(serde_json::from_str::<EventEnvelope>(&text)?, workspace);
        Ok(())
    }

    #[test]
    fn a_filter_with_no_sessions_delivers_everything() {
        let filter = SubscriptionFilter::all();
        let session = SessionId::generate();
        assert!(filter.matches(&EventEnvelope {
            seq: 1,
            session: Some(session),
            kind: "x".to_owned(),
            data: Value::Null,
        }));
        assert!(filter.matches(&EventEnvelope {
            seq: 2,
            session: None,
            kind: "y".to_owned(),
            data: Value::Null,
        }));
    }

    #[test]
    fn a_session_filter_keeps_its_sessions_and_drops_the_rest() -> Result<(), Refusal> {
        let wanted = SessionId::generate();
        let other = SessionId::generate();
        let filter = SubscriptionFilter::sessions(vec![wanted])?;
        assert!(filter.matches(&EventEnvelope {
            seq: 1,
            session: Some(wanted),
            kind: "x".to_owned(),
            data: Value::Null,
        }));
        assert!(!filter.matches(&EventEnvelope {
            seq: 2,
            session: Some(other),
            kind: "x".to_owned(),
            data: Value::Null,
        }));
        assert!(
            !filter.matches(&EventEnvelope {
                seq: 3,
                session: None,
                kind: "daemon.ready".to_owned(),
                data: Value::Null,
            }),
            "a workspace-level event has no session to match"
        );
        Ok(())
    }

    #[test]
    fn an_empty_session_filter_is_refused() {
        let refusal = SubscriptionFilter::sessions(Vec::new()).err();
        assert!(
            matches!(
                refusal,
                Some(Refusal {
                    code: crate::replen_proto::error::Code::InvalidParams,
                    ..
                })
            ),
            "unexpected: {refusal:?}"
        );
    }

    #[test]
    fn a_kind_is_a_dotted_name() {
        assert!(PendingEvent::session(SessionId::generate(), "turn.delta").has_well_formed_kind());
        assert!(PendingEvent::workspace("daemon_ready").has_well_formed_kind());
        assert!(!PendingEvent::workspace("").has_well_formed_kind());
        assert!(!PendingEvent::workspace("turn delta").has_well_formed_kind());
        assert!(!PendingEvent::workspace("Turn.Delta").has_well_formed_kind());
        assert!(!PendingEvent::workspace("x".repeat(65)).has_well_formed_kind());
    }

    #[test]
    fn the_daemon_origin_marker_is_a_stable_wire_string() {
        // The daemon and the TUI match these two strings across crates; the
        // display data is otherwise open. A rename here without the clients is
        // the drift the constants exist to prevent.
        assert_eq!(ORIGIN, "origin");
        assert_eq!(DAEMON_ORIGIN, "daemon");
        assert_eq!(CELL_ORIGIN, "cell");
    }
}
