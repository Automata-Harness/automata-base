//! The session projection: which sessions exist, and what they have done.
//!
//! A session is created by exactly one event and named by everything else that
//! belongs to it. That makes the projection a validator as well as a view: an
//! event that names a session nobody created is a corrupt log, and replay
//! refuses it rather than inventing the session.

use std::collections::BTreeMap;
use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::replen_core::{RunId, SessionId};
use crate::replen_events::{Event, Payload, Seq, Timestamp};

use crate::replen_store::error::ProjectionError;
use crate::replen_store::fingerprint::{Canonical, quote};

/// What one session looks like, derived from its events.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct SessionSummary {
    /// The session.
    pub id: SessionId,
    /// The title it was created with.
    pub title: String,
    /// When it was created, as the creating event recorded it.
    pub created_at: Timestamp,
    /// The position of the creating event.
    pub created_seq: Seq,
    /// The position of the last event that named this session directly.
    ///
    /// Model and tool calls name their run rather than their session, so they
    /// do not move this. The head of the log is
    /// [`Projections::head`](crate::replen_store::Projections::head); this is "when was this
    /// session last spoken about".
    pub last_seq: Seq,
    /// How many times it was resumed.
    pub resumes: u32,
    /// How many prompts it has received.
    pub prompts: u32,
    /// Every run it has started, in creation order.
    pub runs: BTreeSet<RunId>,
}

/// Every session the log names.
#[derive(Clone, Default, PartialEq, Eq, Debug)]
pub struct SessionProjection {
    sessions: BTreeMap<SessionId, SessionSummary>,
}

impl SessionProjection {
    /// The summary for one session, when it exists.
    #[must_use]
    pub fn get(&self, session: SessionId) -> Option<&SessionSummary> {
        self.sessions.get(&session)
    }

    /// How many sessions there are.
    #[must_use]
    pub fn len(&self) -> usize {
        self.sessions.len()
    }

    /// Whether the log names no session at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sessions.is_empty()
    }

    /// Every session, in identifier order.
    pub fn iter(&self) -> impl Iterator<Item = (&SessionId, &SessionSummary)> {
        self.sessions.iter()
    }

    /// Fold one event in.
    ///
    /// # Errors
    ///
    /// Returns [`ProjectionError::DuplicateSession`] when a session is created
    /// twice, and [`ProjectionError::UnknownSession`] when an event names a
    /// session that was never created.
    pub fn apply(&mut self, event: &Event) -> Result<(), ProjectionError> {
        match &event.payload {
            Payload::SessionCreated { session, title } => {
                if self.sessions.contains_key(session) {
                    return Err(ProjectionError::DuplicateSession {
                        seq: event.seq,
                        session: *session,
                    });
                }
                let _ = self.sessions.insert(
                    *session,
                    SessionSummary {
                        id: *session,
                        title: title.clone(),
                        created_at: event.ts,
                        created_seq: event.seq,
                        last_seq: event.seq,
                        resumes: 0,
                        prompts: 0,
                        runs: BTreeSet::new(),
                    },
                );
            }
            Payload::SessionResumed { session } => {
                let summary = self.summary_mut(event, *session)?;
                summary.resumes = summary.resumes.saturating_add(1);
                summary.last_seq = event.seq;
            }
            Payload::PromptSubmitted { session, run, .. } => {
                let summary = self.summary_mut(event, *session)?;
                summary.prompts = summary.prompts.saturating_add(1);
                summary.last_seq = event.seq;
                let _ = summary.runs.insert(*run);
            }
            _ => {}
        }
        Ok(())
    }

    fn summary_mut(
        &mut self,
        event: &Event,
        session: SessionId,
    ) -> Result<&mut SessionSummary, ProjectionError> {
        self.sessions
            .get_mut(&session)
            .ok_or(ProjectionError::UnknownSession {
                seq: event.seq,
                session,
            })
    }
}

impl Canonical for SessionProjection {
    fn write_canonical(&self, out: &mut String) {
        out.push_str("sessions\n");
        for (id, summary) in &self.sessions {
            let _ = writeln!(
                out,
                "  {id} title={} created={} at={} last={} resumes={} prompts={} runs=[{}]",
                quote(&summary.title),
                summary.created_seq,
                summary.created_at,
                summary.last_seq,
                summary.resumes,
                summary.prompts,
                summary
                    .runs
                    .iter()
                    .map(ToString::to_string)
                    .collect::<Vec<String>>()
                    .join(",")
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_store::projection::tests::{event_at, run, seq, session, ts};

    fn summary(projection: &SessionProjection, id: SessionId) -> SessionSummary {
        projection
            .get(id)
            .cloned()
            .unwrap_or_else(|| panic!("session {id} should be projected"))
    }

    #[test]
    fn a_created_session_is_recorded_with_its_title_and_position() -> Result<(), ProjectionError> {
        let mut projection = SessionProjection::default();
        let created = event_at(
            1,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("first light"),
            },
        );
        projection.apply(&created)?;

        let projected = summary(&projection, session(0));
        assert_eq!(projected.title, "first light");
        assert_eq!(projected.created_seq, created.seq);
        assert_eq!(projected.created_at, ts(1));
        assert_eq!(projected.prompts, 0);
        assert!(projected.runs.is_empty());
        Ok(())
    }

    #[test]
    fn prompts_and_resumes_accumulate() -> Result<(), ProjectionError> {
        let mut projection = SessionProjection::default();
        projection.apply(&event_at(
            1,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("t"),
            },
        ))?;
        projection.apply(&event_at(
            2,
            Payload::PromptSubmitted {
                session: session(0),
                run: run(0),
                text: String::from("x"),
            },
        ))?;
        projection.apply(&event_at(
            3,
            Payload::SessionResumed {
                session: session(0),
            },
        ))?;

        let projected = summary(&projection, session(0));
        assert_eq!(projected.prompts, 1);
        assert_eq!(projected.resumes, 1);
        assert_eq!(projected.last_seq, seq(3));
        assert_eq!(projected.runs.len(), 1);
        Ok(())
    }

    #[test]
    fn an_event_for_an_uncreated_session_is_refused() {
        let mut projection = SessionProjection::default();
        let refused = projection.apply(&event_at(
            1,
            Payload::SessionResumed {
                session: session(9),
            },
        ));
        assert!(
            matches!(refused, Err(ProjectionError::UnknownSession { .. })),
            "unexpected: {refused:?}"
        );
        assert!(projection.is_empty());
    }

    #[test]
    fn creating_the_same_session_twice_is_refused() -> Result<(), ProjectionError> {
        let mut projection = SessionProjection::default();
        let created = event_at(
            1,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("t"),
            },
        );
        projection.apply(&created)?;
        let again = projection.apply(&event_at(
            2,
            Payload::SessionCreated {
                session: session(0),
                title: String::from("t"),
            },
        ));
        assert!(
            matches!(again, Err(ProjectionError::DuplicateSession { .. })),
            "unexpected: {again:?}"
        );
        Ok(())
    }
}
