//! The judgments a session records about itself: the outcome verdict, the
//! demoted score, and the session-end pairwise preference.
//!
//! Like every number this crate produces, this is a **projection** over rows the
//! log already holds - `stat.verdict`, `stat.score` and `stat.preference` - and
//! it reads nothing else. Three properties make each judgment worth keeping, and
//! each is a test rather than a claim:
//!
//! * **A verdict is checkable.** The row carries the model's `claim` and the
//!   harness's own `check`. A disagreement is reported, never smoothed over,
//!   because a model that believed it had succeeded and had not is the most
//!   valuable datum here.
//! * **A score must earn its place.** It is a 1-10 number with a reason, and the
//!   predictive test in [`Prediction`] is the gate: a low score on one cell has
//!   to precede a repair within the next [`REPAIR_WINDOW`] events, or the score
//!   is noise and the field is removed. `Prediction` reports which happened; it
//!   is not a truthy verdict dressed as a number.
//! * **A preference is pairwise.** It compares two approaches the session
//!   actually took, so it is a choice between named alternatives rather than a
//!   free-floating ranking.
//!
//! Nothing here enters the model's context. The score is data a report reads,
//! never a running average that flatters the session.

use crate::replen_events::{Event, Payload};

/// The number of events after a score in which a repair counts as its
/// consequence.
///
/// "A low score on cell N must correlate with a retry, an error or a follow-up
/// repair in N+1..N+3" - the item's window, spelled once so the measurement and
/// its documentation cannot drift.
pub const REPAIR_WINDOW: usize = 3;

/// One outcome verdict, as the log recorded it.
///
/// The claim and the check are two fields because the point of the fact is what
/// they say when they disagree. `evidence` is the one-line description of what
/// the harness checked - an exit status, an artifact path, a test name - so a
/// reader can re-run the check rather than trust the word.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Verdict {
    /// The outcome's name, as the model wrote it.
    pub label: String,
    /// What the model claimed happened.
    pub claim: bool,
    /// What the harness's own check found.
    pub check: bool,
    /// What was checked, as `kind:detail`.
    pub evidence: String,
}

impl Verdict {
    /// Whether the claim and the harness's check say the same thing.
    #[must_use]
    pub const fn agreed(&self) -> bool {
        self.claim == self.check
    }

    /// Whether the model claimed one outcome and the harness found another.
    #[must_use]
    pub const fn disagreed(&self) -> bool {
        !self.agreed()
    }
}

/// One subjective judgment: a 1-10 score and the reason that earned it.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Score {
    /// The score, from 1 to 10.
    pub value: u64,
    /// The one-line reason the score was given.
    pub why: String,
}

/// A session-end pairwise preference between two approaches the session took.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Preference {
    /// The first approach the session took.
    pub left: String,
    /// The second approach the session took.
    pub right: String,
    /// Which of the two needed fewer calls: `left` or `right`.
    pub chosen: String,
}

/// The judgments one recorded session holds, folded from its log.
///
/// An empty log projects to no verdicts, no scores and no preferences - a real
/// absence, not an error and not a placeholder.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct JudgmentReport {
    verdicts: Vec<Verdict>,
    scores: Vec<Score>,
    preferences: Vec<Preference>,
}

impl JudgmentReport {
    /// Fold a recorded log into the judgments it holds.
    ///
    /// The slice is read in order and nothing else is consulted. Rows of the
    /// other kinds are ignored; the three judgment kinds are collected in log
    /// order.
    #[must_use]
    pub fn project(events: &[Event]) -> Self {
        let mut report = Self::default();
        for event in events {
            match &event.payload {
                Payload::StatVerdict {
                    label,
                    claim,
                    check,
                    evidence,
                    ..
                } => report.verdicts.push(Verdict {
                    label: label.clone(),
                    claim: *claim,
                    check: *check,
                    evidence: evidence.clone(),
                }),
                Payload::StatScore { value, why, .. } => report.scores.push(Score {
                    value: *value,
                    why: why.clone(),
                }),
                Payload::StatPreference {
                    left,
                    right,
                    chosen,
                    ..
                } => report.preferences.push(Preference {
                    left: left.clone(),
                    right: right.clone(),
                    chosen: chosen.clone(),
                }),
                _ => {}
            }
        }
        report
    }

    /// Every verdict, in log order.
    #[must_use]
    pub fn verdicts(&self) -> &[Verdict] {
        &self.verdicts
    }

    /// The verdicts whose claim and check disagree.
    ///
    /// The single most valuable datum in the report: a model that believed it
    /// had succeeded and had not is a blind spot the next prompt can name.
    pub fn disagreements(&self) -> impl Iterator<Item = &Verdict> {
        self.verdicts.iter().filter(|verdict| verdict.disagreed())
    }

    /// Every score, in log order.
    #[must_use]
    pub fn scores(&self) -> &[Score] {
        &self.scores
    }

    /// Every pairwise preference, in log order.
    #[must_use]
    pub fn preferences(&self) -> &[Preference] {
        &self.preferences
    }
}

/// Whether a low score precedes a repair: the predictive test the score must
/// pass.
///
/// A judgment is stored only with the prediction it must make, and the score's
/// prediction is that a low value on one cell is followed by a retry, an error
/// or a follow-up repair. This counts, for the scores at or below `threshold`
/// and the ones above it, how many were followed by a repair within
/// [`REPAIR_WINDOW`] events. [`Prediction::predicts`] turns the counts into the
/// answer; it is `None` when a bucket is empty, because one sample cannot
/// correlate with anything.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Prediction {
    /// How many scores were at or below the threshold.
    pub low: u64,
    /// How many of those were followed by a repair in the window.
    pub low_repairs: u64,
    /// How many scores were above the threshold.
    pub high: u64,
    /// How many of those were followed by a repair in the window.
    pub high_repairs: u64,
}

impl Prediction {
    /// Measure the prediction over a recorded log.
    ///
    /// A "repair" is an `error.recorded` row or a `tool_call.finished` whose
    /// `ok` is false - the two ways a session's own log says the previous step
    /// did not stand. The window is the next [`REPAIR_WINDOW`] events after the
    /// score row, exclusive of the score row itself.
    #[must_use]
    pub fn measure(events: &[Event], threshold: u64) -> Self {
        let mut prediction = Self::default();
        for (index, event) in events.iter().enumerate() {
            let Payload::StatScore { value, .. } = &event.payload else {
                continue;
            };
            let repaired = events
                .iter()
                .skip(index + 1)
                .take(REPAIR_WINDOW)
                .any(is_repair);
            if *value <= threshold {
                prediction.low = prediction.low.saturating_add(1);
                if repaired {
                    prediction.low_repairs = prediction.low_repairs.saturating_add(1);
                }
            } else {
                prediction.high = prediction.high.saturating_add(1);
                if repaired {
                    prediction.high_repairs = prediction.high_repairs.saturating_add(1);
                }
            }
        }
        prediction
    }

    /// Whether a low score predicts a repair better than a high one.
    ///
    /// `Some(true)` when the low bucket's repair rate is strictly higher,
    /// `Some(false)` when it is not, and `None` when either bucket is empty. The
    /// comparison is cross-multiplied, so no float and no division by zero.
    #[must_use]
    pub const fn predicts(&self) -> Option<bool> {
        if self.low == 0 || self.high == 0 {
            return None;
        }
        Some(self.low_repairs * self.high > self.high_repairs * self.low)
    }

    /// Whether the score failed its test and is noise to be removed.
    ///
    /// True when the low bucket does not predict a repair: either the rates are
    /// equal, the high bucket predicts better, or there is not enough data to
    /// say. A field that cannot be shown to predict is not kept.
    #[must_use]
    pub fn is_noise(&self) -> bool {
        self.predicts() != Some(true)
    }
}

/// Whether one event is a repair signal.
const fn is_repair(event: &Event) -> bool {
    matches!(
        &event.payload,
        Payload::ErrorRecorded { .. } | Payload::ToolCallFinished { ok: false, .. }
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_core::{RunId, SessionId};
    use crate::replen_events::{Actor, EventDraft, Seq, Timestamp};

    const SESSION: &str = "sess_0000000000000000000000000a";
    const RUN: &str = "run_0000000000000000000000000a";

    fn session() -> SessionId {
        SessionId::parse(SESSION).unwrap_or_else(|error| panic!("{SESSION} should parse: {error}"))
    }

    fn run() -> RunId {
        RunId::parse(RUN).unwrap_or_else(|error| panic!("{RUN} should parse: {error}"))
    }

    fn position(value: u64) -> Seq {
        Seq::new(value).unwrap_or_else(|error| panic!("{value} should be a position: {error}"))
    }

    fn stamp(seq: u64) -> Timestamp {
        Timestamp::from_millis(1_000 + i64::from(u32::try_from(seq).unwrap_or_default()))
    }

    /// A two-valued fixture truth.
    #[derive(Clone, Copy)]
    enum Truth {
        True,
        False,
    }

    /// One `stat.verdict` row.
    fn verdict(seq: u64, label: &str, claim: Truth, check: Truth, evidence: &str) -> Event {
        let claim = matches!(claim, Truth::True);
        let check = matches!(check, Truth::True);
        EventDraft::new(
            stamp(seq),
            Actor::System,
            Payload::StatVerdict {
                session: session(),
                run: run(),
                label: label.to_owned(),
                claim,
                check,
                evidence: evidence.to_owned(),
            },
        )
        .at(position(seq))
    }

    /// One `stat.score` row.
    fn score(seq: u64, value: u64, why: &str) -> Event {
        EventDraft::new(
            stamp(seq),
            Actor::System,
            Payload::StatScore {
                session: session(),
                run: run(),
                value,
                why: why.to_owned(),
            },
        )
        .at(position(seq))
    }

    /// One `stat.preference` row.
    fn preference(seq: u64, left: &str, right: &str, chosen: &str) -> Event {
        EventDraft::new(
            stamp(seq),
            Actor::System,
            Payload::StatPreference {
                session: session(),
                run: run(),
                left: left.to_owned(),
                right: right.to_owned(),
                chosen: chosen.to_owned(),
            },
        )
        .at(position(seq))
    }

    /// One `error.recorded` row: a repair signal.
    fn error(seq: u64) -> Event {
        EventDraft::new(
            stamp(seq),
            Actor::System,
            Payload::ErrorRecorded {
                session: session(),
                run: Some(run()),
                code: String::from("tool.failed"),
                message: String::from("the last step did not stand"),
            },
        )
        .at(position(seq))
    }

    /// One `tool_call.finished` row whose `ok` the caller chooses.
    fn finished(seq: u64, ok: Truth) -> Event {
        let ok = matches!(ok, Truth::True);
        EventDraft::new(
            stamp(seq),
            Actor::Tool {
                tool: String::from("repl"),
            },
            Payload::ToolCallFinished {
                run: run(),
                tool: String::from("repl"),
                ok,
                summary: String::from("2"),
            },
        )
        .at(position(seq))
    }

    #[test]
    fn verdict_a_disagreement_between_claim_and_check_is_reported() {
        // The model says the gate is green; the harness's exit status says it is
        // not. That disagreement is the datum, and it must survive the
        // projection rather than being collapsed into one `ok`.
        let events = [
            verdict(1, "the gate is green", Truth::True, Truth::False, "exit:1"),
            verdict(
                2,
                "the tests pass",
                Truth::True,
                Truth::True,
                "test:python/tests/test_stat.py",
            ),
        ];
        let report = JudgmentReport::project(&events);
        assert_eq!(report.verdicts().len(), 2);
        let disagreements: Vec<&str> = report
            .disagreements()
            .map(|verdict| verdict.label.as_str())
            .collect();
        assert_eq!(disagreements, ["the gate is green"]);
        assert!(report.verdicts()[0].disagreed());
        assert!(report.verdicts()[1].agreed());
    }

    #[test]
    fn verdict_a_low_score_predicts_a_following_repair() {
        // A low score is followed by an error; a high score is followed by a
        // clean finish. The low bucket repairs and the high bucket does not, so
        // the score earns its place.
        let events = [
            score(1, 2, "the first attempt thrashed"),
            error(2),
            score(3, 9, "the second attempt was direct"),
            finished(4, Truth::True),
        ];
        let prediction = Prediction::measure(&events, 5);
        assert_eq!(
            prediction,
            Prediction {
                low: 1,
                low_repairs: 1,
                high: 1,
                high_repairs: 0,
            }
        );
        assert_eq!(prediction.predicts(), Some(true));
        assert!(!prediction.is_noise());
    }

    #[test]
    fn verdict_a_score_that_predicts_nothing_is_noise() {
        // The control: here the high score is the one followed by a repair and
        // the low score is not, so a low score predicts the opposite. The test
        // must say so rather than being vacuous.
        let events = [
            score(1, 2, "a low score that nothing followed"),
            finished(2, Truth::True),
            score(3, 9, "a high score that broke the next cell"),
            error(4),
        ];
        let prediction = Prediction::measure(&events, 5);
        assert_eq!(prediction.predicts(), Some(false));
        assert!(prediction.is_noise());
    }

    #[test]
    fn verdict_one_bucket_cannot_correlate_with_anything() {
        // One sample is not a correlation: with no high scores the prediction
        // is `None`, and a field that cannot be shown to predict is noise.
        let events = [score(1, 3, "the only score"), error(2)];
        let prediction = Prediction::measure(&events, 5);
        assert_eq!(prediction.predicts(), None);
        assert!(prediction.is_noise());
    }

    #[test]
    fn verdict_the_preference_names_one_of_the_two_approaches() {
        // The pairwise choice is between two approaches the session actually
        // took, and `chosen` names one of them - never a third thing.
        let events = [preference(
            1,
            "the grep-then-read path",
            "the single ai.fs search",
            "the single ai.fs search",
        )];
        let report = JudgmentReport::project(&events);
        assert_eq!(report.preferences().len(), 1);
        let only = &report.preferences()[0];
        assert_eq!(only.chosen, only.right);
        assert_ne!(only.chosen, only.left);
    }

    #[test]
    fn verdict_an_empty_log_projects_to_no_judgments() {
        let report = JudgmentReport::project(&[]);
        assert_eq!(report.verdicts(), []);
        assert_eq!(report.scores(), []);
        assert_eq!(report.preferences(), []);
        assert_eq!(report.disagreements().count(), 0);
        assert_eq!(Prediction::measure(&[], 5), Prediction::default());
    }
}
