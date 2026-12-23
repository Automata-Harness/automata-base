//! The inbox: a question's state, folded from the facts.
//!
//! # The inbox is a projection, so a restart is a fold
//!
//! Nothing in [`Inbox`] is authoritative. The log is, and [`Inbox::replay`]
//! rebuilds the inbox from it: same events, same inbox, on this machine or the
//! next process. That is what makes an unanswered question durable - it is not
//! held in a variable that a restart drops, it is a fact that a replay reads
//! back.
//!
//! # Nothing expires by itself
//!
//! [`Inbox::view`] takes `now_ms` and uses it for one thing: how long a question
//! has waited. It never changes a [`State`]. A question stays `open` for a year
//! of wall clock if nobody answers it, because the only way to close it is a
//! fact, and a fact names who recorded it and why. A question that quietly
//! stopped being open would be a blocked run that looks slow, and the run would
//! be the last thing anybody suspected.
//!
//! # Ordering is total and inherited
//!
//! Ids are assigned in log order, the rows are kept in id order, and the view
//! sorts by waiting time then id. There is no map here and no iteration over a
//! hash, so two replays of one log produce the same bytes in the same order on
//! every machine.

use automata_core::RunId;

use crate::ask::{Question, QuestionDraft, QuestionId};
use crate::error::QuestionError;
use crate::event::{Answer, AnswerSource, DuplicateAsk, QuestionEvent};
/// Where a question is in its life.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum State {
    /// Asked, and nobody has answered.
    Open,
    /// Answered by a policy rule, without a person.
    AutoAnswered,
    /// Answered by a person or by a deadline the caller recorded.
    Answered,
    /// Closed unanswered because it ran out of time.
    Expired,
    /// Withdrawn by whoever asked it.
    Cancelled,
}

impl State {
    /// Every state, in the order a log can reach them.
    pub const ALL: [Self; 5] = [
        Self::Open,
        Self::AutoAnswered,
        Self::Answered,
        Self::Expired,
        Self::Cancelled,
    ];

    /// The word the item, an event and a report use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::AutoAnswered => "auto_answered",
            Self::Answered => "answered",
            Self::Expired => "expired",
            Self::Cancelled => "cancelled",
        }
    }

    /// Whether the question still waits for an answer.
    ///
    /// `open` is the only state that does. A question answered by a rule is
    /// closed: the rule spoke, and the owner can still see it and disagree, but
    /// it is not blocking anything while they decide.
    #[must_use]
    pub const fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }
}

impl core::fmt::Display for State {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// An answer as the log recorded it, with its source and its reason.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct RecordedAnswer {
    /// What was chosen.
    pub answer: Answer,
    /// Who or what chose it.
    pub source: AnswerSource,
    /// When it was recorded.
    pub at_ms: u64,
    /// Why, in the answerer's words or the rule's.
    pub rationale: String,
}

/// One question, as the inbox holds it.
#[derive(Clone, PartialEq, Eq, Debug)]
struct Row {
    question: Question,
    state: State,
    answer: Option<RecordedAnswer>,
    merges: Vec<Merge>,
}

/// A second ask folded into a question, with the reason it was folded in.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Merge {
    /// The ask that was folded in.
    pub duplicate: DuplicateAsk,
    /// Why it was folded in rather than opened.
    pub rationale: String,
}

/// The questions of a workspace, folded from their facts.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Inbox {
    rows: Vec<Row>,
}

impl Inbox {
    /// An inbox with nothing in it.
    #[must_use]
    pub fn empty() -> Self {
        Self { rows: Vec::new() }
    }

    /// Rebuild the inbox from its facts, in log order.
    ///
    /// # Errors
    ///
    /// The first [`QuestionError`] an event raises: a duplicate id, an event for
    /// a question nobody asked, or an answer to a question that is already
    /// closed. A replay that skipped a bad event would be a projection that
    /// disagrees with its log, which is worse than a refusal.
    pub fn replay(events: impl IntoIterator<Item = QuestionEvent>) -> Result<Self, QuestionError> {
        let mut inbox = Self::empty();
        for event in events {
            inbox.apply(event)?;
        }
        Ok(inbox)
    }

    /// Fold one fact in.
    ///
    /// # Errors
    ///
    /// [`QuestionError::DuplicateId`] when an `Asked` event reuses an id,
    /// [`QuestionError::UnknownQuestion`] when any other event names a question
    /// the log has never seen, [`QuestionError::AlreadyClosed`] when an answer
    /// or a closure arrives for a question that is no longer open, and the
    /// draft's own refusals for an `Asked` event whose options do not agree with
    /// its recommendation.
    pub fn apply(&mut self, event: QuestionEvent) -> Result<(), QuestionError> {
        match event {
            QuestionEvent::Asked { question, .. } => {
                if self.find(question.id).is_some() {
                    return Err(QuestionError::DuplicateId { id: question.id });
                }
                let question = Question::checked(question)?;
                self.rows.push(Row {
                    question,
                    state: State::Open,
                    answer: None,
                    merges: Vec::new(),
                });
            }
            QuestionEvent::Answered {
                id,
                answer,
                source,
                at_ms,
                rationale,
            } => {
                let state = if source.is_policy() {
                    State::AutoAnswered
                } else {
                    State::Answered
                };
                let row = self.open_row(id)?;
                row.state = state;
                row.answer = Some(RecordedAnswer {
                    answer,
                    source,
                    at_ms,
                    rationale,
                });
            }
            QuestionEvent::Expired { id, .. } => {
                self.open_row(id)?.state = State::Expired;
            }
            QuestionEvent::Cancelled { id, .. } => {
                self.open_row(id)?.state = State::Cancelled;
            }
            QuestionEvent::Merged {
                into,
                duplicate,
                rationale,
            } => {
                let Some(index) = self.find(into) else {
                    return Err(QuestionError::UnknownQuestion { id: into });
                };
                let Some(row) = self.rows.get_mut(index) else {
                    return Err(QuestionError::UnknownQuestion { id: into });
                };
                row.merges.push(Merge {
                    duplicate,
                    rationale,
                });
            }
        }
        Ok(())
    }

    /// How many questions the log holds, in every state.
    #[must_use]
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    /// Whether no question has ever been asked here.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The id the next question will take.
    ///
    /// Derived from the log rather than counted in a field, so a replay of the
    /// same events offers the same next id and a restart does not renumber
    /// anything.
    #[must_use]
    pub fn next_id(&self) -> QuestionId {
        self.rows
            .iter()
            .map(|row| row.question.id())
            .max()
            .map_or_else(QuestionId::first, QuestionId::next)
    }

    /// Where a question is in its life.
    #[must_use]
    pub fn state(&self, id: QuestionId) -> Option<State> {
        self.rows
            .iter()
            .find(|row| row.question.id() == id)
            .map(|row| row.state)
    }

    /// One question.
    #[must_use]
    pub fn question(&self, id: QuestionId) -> Option<&Question> {
        self.rows
            .iter()
            .find(|row| row.question.id() == id)
            .map(|row| &row.question)
    }

    /// The answer a question got, when it got one.
    #[must_use]
    pub fn answer(&self, id: QuestionId) -> Option<&RecordedAnswer> {
        self.rows
            .iter()
            .find(|row| row.question.id() == id)
            .and_then(|row| row.answer.as_ref())
    }

    /// The second and later asks folded into a question, in log order.
    #[must_use]
    pub fn duplicates(&self, id: QuestionId) -> Option<&[Merge]> {
        self.rows
            .iter()
            .find(|row| row.question.id() == id)
            .map(|row| row.merges.as_slice())
    }

    /// Every question still waiting for an answer, in id order.
    #[must_use]
    pub fn open(&self) -> Vec<&Question> {
        self.rows
            .iter()
            .filter(|row| row.state.is_open())
            .map(|row| &row.question)
            .collect()
    }

    /// The open questions that stop the work, in id order.
    #[must_use]
    pub fn blocking(&self) -> Vec<&Question> {
        self.rows
            .iter()
            .filter(|row| row.state.is_open() && row.question.blocking())
            .map(|row| &row.question)
            .collect()
    }

    /// The runs that are blocked on a question nobody answered.
    ///
    /// A run with an open blocking question is blocked, not slow. This is the
    /// list that says so, and it is derived from the facts rather than from a
    /// run's own record: a run that has not noticed it is blocked is still
    /// blocked.
    #[must_use]
    pub fn blocked_runs(&self) -> Vec<RunId> {
        let mut runs: Vec<RunId> = self
            .rows
            .iter()
            .filter(|row| row.state.is_open() && row.question.blocking())
            .filter_map(|row| row.question.run())
            .collect();
        runs.sort_unstable();
        runs.dedup();
        runs
    }

    /// The open question a draft would duplicate, if any.
    ///
    /// The lowest id wins, so the answer does not depend on the order the rows
    /// happen to be in: two replays of one log merge into the same question.
    /// Only open questions are candidates - a question that has been answered is
    /// history, and asking it again is a new question with a new answer.
    #[must_use]
    pub fn duplicate_of(&self, draft: &QuestionDraft) -> Option<QuestionId> {
        self.rows
            .iter()
            .filter(|row| row.state.is_open())
            .find(|row| row.question.kind() == draft.kind() && row.question.text() == draft.text())
            .map(|row| row.question.id())
    }

    /// What a client draws: the blocking questions, then the waiting ones.
    ///
    /// Both lists are ordered by how long they have waited, longest first, and
    /// by id where two are equally old. A total order, so the inbox does not
    /// reshuffle itself between two draws of the same state.
    #[must_use]
    pub fn view(&self, now_ms: u64) -> InboxView<'_> {
        let mut blocking = Vec::new();
        let mut waiting = Vec::new();
        for row in &self.rows {
            if !row.state.is_open() {
                continue;
            }
            let entry = Waiting {
                question: &row.question,
                waited_ms: now_ms.saturating_sub(row.question.asked_at_ms()),
            };
            if row.question.blocking() {
                blocking.push(entry);
            } else {
                waiting.push(entry);
            }
        }
        sort_by_wait(&mut blocking);
        sort_by_wait(&mut waiting);
        InboxView { blocking, waiting }
    }

    fn find(&self, id: QuestionId) -> Option<usize> {
        self.rows.iter().position(|row| row.question.id() == id)
    }

    fn open_row(&mut self, id: QuestionId) -> Result<&mut Row, QuestionError> {
        let Some(index) = self.find(id) else {
            return Err(QuestionError::UnknownQuestion { id });
        };
        let row = self
            .rows
            .get_mut(index)
            .ok_or(QuestionError::UnknownQuestion { id })?;
        if !row.state.is_open() {
            return Err(QuestionError::AlreadyClosed {
                id,
                state: row.state,
            });
        }
        Ok(row)
    }
}

/// One question as a client draws it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Waiting<'a> {
    /// The question, with its options, its recommendation and its evidence.
    pub question: &'a Question,
    /// How long it has waited, as of the `now_ms` the caller passed.
    pub waited_ms: u64,
}

/// The inbox as a client draws it: what blocks, and what waits.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct InboxView<'a> {
    /// The open questions that stop the work, longest wait first.
    pub blocking: Vec<Waiting<'a>>,
    /// The open questions that do not, longest wait first.
    pub waiting: Vec<Waiting<'a>>,
}

impl InboxView<'_> {
    /// Whether nothing is waiting for an answer.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.blocking.is_empty() && self.waiting.is_empty()
    }

    /// How many questions the view holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.blocking.len() + self.waiting.len()
    }
}

/// Longest wait first, then lowest id: a total order over the rows.
fn sort_by_wait(rows: &mut [Waiting<'_>]) {
    rows.sort_by(|left, right| {
        right
            .waited_ms
            .cmp(&left.waited_ms)
            .then(left.question.id().cmp(&right.question.id()))
    });
}
