//! What a worker files: suggestions, and questions it may not open.
//!
//! # A worker reports, and the report holds strings
//!
//! `SPEC.md` section 10 says an implementer and a reviewer cannot ask the user.
//! What they can do is put material in front of the orchestrator: a suggestion,
//! which is a change somebody might make, and a question, which is a thing they
//! could not decide. Both arrive as text, because that is all a worker is
//! entitled to: turning text into a [`QuestionDraft`](crate::replen_questions::QuestionDraft) -
//! choosing the kind, the options and the recommendation - is the orchestrator's
//! work, and turning a draft into a question is its authority's.
//!
//! That is why there is no `DeferredQuestion` type here with a door onto
//! [`Question`](crate::replen_questions::Question). A type with no door is a wall; a type that does
//! not exist is not a thing to walk around.
//!
//! # The report is checked before it is read
//!
//! [`WorkerReport::from_validated`] takes a
//! [`Validated`] - the proof `replen-roles` mints when a
//! report matches a role's schema - so a malformed report cannot reach this
//! crate: the schema check happens first, in the crate that owns the schema.

use crate::replen_roles::{RoleId, Validated};
use serde_json::Value;

use crate::replen_questions::error::QuestionError;

/// A change a worker thinks somebody should make.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Suggestion {
    text: String,
    evidence: Vec<String>,
}

impl Suggestion {
    /// A suggestion, in the worker's words.
    #[must_use]
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            text: text.into(),
            evidence: Vec::new(),
        }
    }

    /// Add one line of evidence: why the suggestion is worth acting on.
    #[must_use]
    pub fn with_evidence(mut self, line: impl Into<String>) -> Self {
        self.evidence.push(line.into());
        self
    }

    /// The suggestion.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What backs it.
    #[must_use]
    pub fn evidence(&self) -> &[String] {
        &self.evidence
    }
}

/// What a worker's report carries for the orchestrator.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct WorkerReport {
    suggestions: Vec<Suggestion>,
    questions: Vec<String>,
}

impl WorkerReport {
    /// An empty report.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Read a worker's report out of a report the schema already accepted.
    ///
    /// # Errors
    ///
    /// [`QuestionError::WrongReport`] when the report is one of the roles that
    /// may ask - the plan agent's, the orchestrator's or the mentor's. Those
    /// three roles have a door of their own; reading one as a worker report
    /// would hide a question behind a suggestion.
    pub fn from_validated(validated: &Validated) -> Result<Self, QuestionError> {
        match validated.role() {
            RoleId::Implementer => {}
            RoleId::Plan => return Err(QuestionError::WrongReport { role: RoleId::Plan }),
        }
        let value = validated.value();
        // The schema the report passed declares both members as arrays of
        // strings, so the filters below cannot drop anything in a report that
        // reached here. They are written as filters rather than as a second
        // check because the check is `replen-roles`', and a second one would be a
        // second answer to "is this report well formed".
        Ok(Self {
            suggestions: strings(value, "suggestions")
                .into_iter()
                .map(Suggestion::new)
                .collect(),
            questions: strings(value, "questions"),
        })
    }

    /// The suggestions, in the order the worker filed them.
    #[must_use]
    pub fn suggestions(&self) -> &[Suggestion] {
        &self.suggestions
    }

    /// The questions the worker could not decide, in its own words.
    #[must_use]
    pub fn questions(&self) -> &[String] {
        &self.questions
    }

    /// Whether the worker filed nothing for the orchestrator.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.suggestions.is_empty() && self.questions.is_empty()
    }

    /// Add a suggestion.
    #[must_use]
    pub fn with_suggestion(mut self, suggestion: Suggestion) -> Self {
        self.suggestions.push(suggestion);
        self
    }

    /// Add a question, as text.
    #[must_use]
    pub fn with_question(mut self, text: impl Into<String>) -> Self {
        self.questions.push(text.into());
        self
    }
}

/// The string members of a report, in order.
fn strings(value: &Value, member: &str) -> Vec<String> {
    value
        .get(member)
        .and_then(Value::as_array)
        .map_or_default(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
}

#[cfg(test)]
mod tests {
    use crate::replen_roles::{Role, RoleId};
    use serde_json::json;

    use super::{Suggestion, WorkerReport};
    use crate::replen_questions::error::QuestionError;

    type Fallible = Result<(), Box<dyn std::error::Error>>;

    fn report(id: RoleId, body: &serde_json::Value) -> Result<WorkerReport, QuestionError> {
        // The schema is `replen-roles`' and is checked there; this module only
        // reads what it accepted.
        let role = Role::of(id).map_err(|_| QuestionError::WrongReport { role: id })?;
        let validated = role
            .validate_output(body)
            .map_err(|_| QuestionError::WrongReport { role: id })?;
        WorkerReport::from_validated(&validated)
    }

    #[test]
    fn a_worker_report_carries_suggestions_and_questions_as_text() -> Fallible {
        let body = json!({
            "outcome": "in-review",
            "commit": "abc1234",
            "summary": "the crate is written",
            "files": ["crates/replen-questions/src/lib.rs"],
            "evidence": [{ "cmd": "cargo test -p replen-questions --locked", "exit": 0 }],
            "deviations": ["none"],
            "suggestions": ["the census should own the dev-dependencies"],
            "questions": ["should the inbox live in the TUI crate?"]
        });
        let report = report(RoleId::Implementer, &body)?;
        assert_eq!(report.suggestions().len(), 1);
        assert_eq!(
            report.suggestions().first().map(Suggestion::text),
            Some("the census should own the dev-dependencies")
        );
        assert_eq!(report.questions().len(), 1);
        // What a worker files is a string, not a question: there is no id, no
        // options and no state, because the worker may not open one.
        assert_eq!(
            report.questions().first().map(String::as_str),
            Some("should the inbox live in the TUI crate?")
        );
        Ok(())
    }
}
