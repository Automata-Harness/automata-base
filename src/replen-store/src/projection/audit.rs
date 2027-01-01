//! The audit projection: the log as an ordered, human-readable trail.
//!
//! Every event lands here, including the ones this build does not understand.
//! That is the point: an audit that silently skipped a row it could not parse
//! would be an audit with a hole, and a hole is exactly what an audit exists to
//! rule out.
//!
//! The two questions it answers are "what happened under this command" and
//! "what did this event cause". Both are answered from the log itself rather
//! than from a second index, because a second index is a second thing that can
//! disagree with the log.

use std::fmt::Write as _;

use crate::replen_events::{Actor, Correlation, Event, Seq, Timestamp};

use crate::replen_store::fingerprint::{Canonical, quote};

/// One row of the audit trail.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct AuditEntry {
    /// The position in the log.
    pub seq: Seq,
    /// When the caller said it happened.
    pub ts: Timestamp,
    /// Who caused it.
    pub actor: Actor,
    /// The tag, kept as text so an unknown one is still readable.
    pub kind: String,
    /// The command it belongs to.
    pub correlation: Option<Correlation>,
    /// The event that caused it.
    pub causation: Option<Seq>,
}

/// The whole log, in order.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct AuditProjection {
    entries: Vec<AuditEntry>,
}

impl AuditProjection {
    /// Every entry, in log order.
    #[must_use]
    pub fn entries(&self) -> &[AuditEntry] {
        &self.entries
    }

    /// How many entries there are. This is the length of the log.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the log is empty.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Everything recorded under one command, in log order.
    #[must_use]
    pub fn chain(&self, correlation: &Correlation) -> Vec<&AuditEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.correlation.as_ref() == Some(correlation))
            .collect()
    }

    /// Everything one event caused, directly.
    #[must_use]
    pub fn caused_by(&self, cause: Seq) -> Vec<&AuditEntry> {
        self.entries
            .iter()
            .filter(|entry| entry.causation == Some(cause))
            .collect()
    }

    /// Fold one event in. This never refuses: an audit records what is there.
    pub fn apply(&mut self, event: &Event) {
        self.entries.push(AuditEntry {
            seq: event.seq,
            ts: event.ts,
            actor: event.actor.clone(),
            kind: event.kind().to_owned(),
            correlation: event.correlation.clone(),
            causation: event.causation,
        });
    }
}

impl Canonical for AuditProjection {
    fn write_canonical(&self, out: &mut String) {
        out.push_str("audit\n");
        for entry in &self.entries {
            let _ = writeln!(
                out,
                "  {} ts={} actor={} kind={} correlation={} causation={}",
                entry.seq,
                entry.ts,
                quote(&entry.actor.as_wire()),
                quote(&entry.kind),
                entry
                    .correlation
                    .as_ref()
                    .map_or_else(|| String::from("-"), |value| quote(value.as_str())),
                entry
                    .causation
                    .map_or_else(|| String::from("-"), |value| value.to_string())
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_events::Payload;
    use crate::replen_store::projection::tests::{event_at, event_linked, session};

    fn created() -> Payload {
        Payload::SessionCreated {
            session: session(0),
            title: String::from("t"),
        }
    }

    #[test]
    fn every_event_lands_in_the_audit_in_order() {
        let mut projection = AuditProjection::default();
        projection.apply(&event_at(1, created()));
        projection.apply(&event_at(
            2,
            Payload::SessionResumed {
                session: session(0),
            },
        ));
        assert_eq!(projection.len(), 2);
        let kinds: Vec<&str> = projection
            .entries()
            .iter()
            .map(|entry| entry.kind.as_str())
            .collect();
        assert_eq!(kinds, ["session.created", "session.resumed"]);
    }

    #[test]
    fn an_unknown_kind_is_still_audited() {
        let mut projection = AuditProjection::default();
        projection.apply(&event_at(
            1,
            Payload::Unknown {
                kind: String::from("addon.custom"),
                body: String::from("{}"),
            },
        ));
        assert_eq!(projection.len(), 1);
        assert_eq!(
            projection.entries().first().map(|e| e.kind.as_str()),
            Some("addon.custom")
        );
    }

    #[test]
    fn a_command_chain_and_a_causation_chain_are_both_answerable() {
        let mut projection = AuditProjection::default();
        let correlation = Correlation::new("cor_1");
        let first = event_linked(1, created(), Some("cor_1"), None);
        projection.apply(&first);
        let second = event_linked(
            2,
            Payload::SessionResumed {
                session: session(0),
            },
            Some("cor_1"),
            Some(1),
        );
        projection.apply(&second);
        projection.apply(&event_at(
            3,
            Payload::SessionResumed {
                session: session(0),
            },
        ));

        assert_eq!(projection.chain(&correlation).len(), 2);
        assert_eq!(projection.caused_by(first.seq).len(), 1);
        assert_eq!(projection.caused_by(second.seq), Vec::<&AuditEntry>::new());
    }
}
