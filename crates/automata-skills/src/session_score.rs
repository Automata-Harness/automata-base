//! Scoring a candidate: the deterministic half of "this looks reusable".
//!
//! # A score, not an opinion
//!
//! The score is integer arithmetic over the counts in [`Facts`], with every
//! term capped so that one very popular helper cannot drown the rest and every
//! weight declared in one place. There is no float in it, no hash iteration and
//! no clock, and the caps are constants rather than fractions of the session,
//! so a log of twenty cells and a log of two thousand score the same helper the
//! same way. That is what makes the ranking reproducible.
//!
//! # Signals
//!
//! Seven, each answering a different question, and each with a reason attached
//! so a reader can see which one moved the number:
//!
//! | signal | question |
//! |---|---|
//! | `reuse` | how many call sites does the log show? |
//! | `spread` | how many distinct cells called it? |
//! | `tasks` | how many distinct tasks called it? |
//! | `substance` | how many lines is it? |
//! | `repetition` | how many times did the session run this exact source? |
//! | `failures` | how many of its call sites were in a cell that raised? |
//! | `host`, `closure` | does it reach outside itself? |
//! | `unused` | did anything call it at all? |
//!
//! `reuse` counts places in the source, not executions: the log records the
//! source a cell ran, never how many times a loop body inside it ran, so a
//! helper called once inside `for _ in range(1000)` scores as one site. A cell
//! the session ran twice is one place too, and the re-run is `repetition`'s
//! fact, not `reuse`'s. `session` says why in full; the short version is that a
//! number this module cannot measure is a number it does not report.
//!
//! `substance` is the one signal that is not purely about use, and it is there
//! because a two-line wrapper is the thing distillation should refuse: it costs
//! more to package than to rewrite. The signals that count against a subject
//! are the ones that predict a candidate that cannot be shipped as a pure
//! function: a call that reached the host, and a body that reads session state.
//!
//! # Risk is a separate answer from score
//!
//! A helper can have twenty call sites and still be a bad skill: if it calls
//! `open`, activating it would grant a filesystem permission the model did not
//! ask for. So risk is computed from what the body does, not from how popular
//! it is, and a high risk rejects a candidate no matter what its score says.
//!
//! # The recommendation is not an installation
//!
//! [`Recommendation::Propose`] means "worth a distillation attempt". Nothing in
//! this crate installs it; the first activation of a learned skill is a human
//! decision (`SPEC.md` section 4, rung 5).

use super::{Effect, Facts, Subject};

/// How many places in the source a score counts before it stops counting.
const CALL_CAP: u64 = 10;
/// How many distinct cells a score counts.
const CELL_CAP: u64 = 5;
/// How many distinct tasks a score counts.
const TASK_CAP: u64 = 3;
/// How many lines of body a score counts.
const LINE_CAP: u64 = 10;
/// How many repeated runs a score counts.
const REPEAT_CAP: u64 = 5;
/// How many call sites in a cell that raised a score counts against a subject.
const FAILURE_CAP: u64 = 3;

/// What each signal is worth, in points.
///
/// The default is a starting point an operator can move: the weights are a
/// policy value, not a constant of the crate, because "reusable" is a judgement
/// about a project and not about the log.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Weights {
    /// Per call site, and at most ten call sites count.
    pub call: u32,
    /// Per distinct cell, and at most five cells count.
    pub cell: u32,
    /// Per distinct task, and at most three tasks count.
    pub task: u32,
    /// Per line of body, and at most ten lines count.
    pub line: u32,
    /// Per repeated run of one exact source, and at most five runs count.
    pub repeat: u32,
    /// Against, per call site in a cell that raised, and at most three such
    /// sites count.
    pub failure: u32,
    /// Against, once, when the body reaches the host.
    pub host: u32,
    /// Against, once, when the body reads session state.
    pub closure: u32,
}

impl Default for Weights {
    fn default() -> Self {
        Self {
            call: 3,
            cell: 2,
            task: 4,
            line: 2,
            repeat: 5,
            failure: 4,
            host: 6,
            closure: 2,
        }
    }
}

/// How candidates are scored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Policy {
    /// What each signal is worth.
    pub weights: Weights,
    /// The score at or above which a candidate is worth distilling.
    pub min_score: u32,
}

impl Default for Policy {
    fn default() -> Self {
        Self {
            weights: Weights::default(),
            min_score: 8,
        }
    }
}

/// How much a candidate would cost to trust.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Risk {
    /// No host call, no session state, no failure: a function of its arguments.
    Low,
    /// It reads session state, or a call site of it landed in a cell that
    /// raised.
    Medium,
    /// It reaches the host, so a skill built from it would need a permission.
    High,
}

impl Risk {
    /// The class as one word, as the Skills pane prints it.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Risk::Low => "low",
            Risk::Medium => "medium",
            Risk::High => "high",
        }
    }
}

/// What to do with a candidate.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Recommendation {
    /// Worth a distillation attempt (S5.10).
    Propose,
    /// Real, but not yet worth the attempt.
    Observe,
    /// Not worth an attempt, and the reasons say why.
    Reject,
}

impl Recommendation {
    /// The recommendation as one word.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Recommendation::Propose => "propose",
            Recommendation::Observe => "observe",
            Recommendation::Reject => "reject",
        }
    }
}

/// One signal's contribution, for and against.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Reason {
    /// The signal's name, which is what a reader branches on.
    pub signal: &'static str,
    /// Its contribution to the score. Negative is a reason against.
    pub weight: i32,
    /// The count it was computed from, in words.
    pub detail: String,
}

/// What the scoring made of a subject.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Judgement {
    /// The score, clamped to zero rather than wrapping.
    pub score: u32,
    /// How much a candidate would cost to trust.
    pub risk: Risk,
    /// What to do with it.
    pub recommendation: Recommendation,
    /// Every signal that moved the score, in the order they were applied.
    pub reasons: Vec<Reason>,
}

impl Policy {
    /// Score one subject.
    ///
    /// `lines` is the body's length for a callable and zero for a sequence;
    /// `effect` is `None` for a sequence, which has no body to classify.
    #[must_use]
    pub fn judge(
        &self,
        subject: &Subject,
        facts: &Facts,
        lines: u64,
        effect: Option<Effect>,
    ) -> Judgement {
        let weights = self.weights;
        let mut score: i64 = 0;
        let mut reasons: Vec<Reason> = Vec::new();

        term(
            &mut score,
            &mut reasons,
            "reuse",
            weights.call,
            facts.call_sites,
            CALL_CAP,
            "call sites in the log",
        );
        term(
            &mut score,
            &mut reasons,
            "spread",
            weights.cell,
            facts.cells,
            CELL_CAP,
            "distinct cells",
        );
        term(
            &mut score,
            &mut reasons,
            "tasks",
            weights.task,
            facts.tasks,
            TASK_CAP,
            "distinct tasks",
        );
        if matches!(subject, Subject::Callable(_)) {
            term(
                &mut score,
                &mut reasons,
                "substance",
                weights.line,
                lines,
                LINE_CAP,
                "lines of body",
            );
        }
        term(
            &mut score,
            &mut reasons,
            "repetition",
            weights.repeat,
            facts.repeats,
            REPEAT_CAP,
            "runs of the same source",
        );
        penalty(
            &mut score,
            &mut reasons,
            "failures",
            weights.failure,
            facts.failures,
            FAILURE_CAP,
            "call sites in a cell that raised",
        );
        match effect {
            Some(Effect::Host) => penalty(
                &mut score,
                &mut reasons,
                "host",
                weights.host,
                1,
                1,
                "call reaches the host",
            ),
            Some(Effect::Session) => penalty(
                &mut score,
                &mut reasons,
                "closure",
                weights.closure,
                1,
                1,
                "body reads session state",
            ),
            _ => {}
        }

        self.verdict(effect, facts, score, reasons)
    }

    /// Turn the weighted score into the judgement, including the risk band.
    ///
    /// A helper nothing called and no cell repeated has no reuse to distil.
    /// The score can still be positive - it has a body, and a body scores - so
    /// the refusal is stated here rather than left to the weights.
    fn verdict(
        &self,
        effect: Option<Effect>,
        facts: &Facts,
        score: i64,
        mut reasons: Vec<Reason>,
    ) -> Judgement {
        let risk = match effect {
            Some(Effect::Host) => Risk::High,
            Some(Effect::Session) if facts.failures > 0 => Risk::High,
            Some(Effect::Session) => Risk::Medium,
            None if facts.failures > 0 => Risk::Medium,
            _ => Risk::Low,
        };
        let unused = facts.call_sites == 0 && facts.repeats == 0;
        if unused {
            reasons.push(Reason {
                signal: "unused",
                weight: 0,
                detail: String::from("no call site in the log"),
            });
        }
        let score = u32::try_from(score.max(0)).unwrap_or(u32::MAX);
        let recommendation = if unused || score == 0 || risk == Risk::High {
            Recommendation::Reject
        } else if score >= self.min_score {
            Recommendation::Propose
        } else {
            Recommendation::Observe
        };
        Judgement {
            score,
            risk,
            recommendation,
            reasons,
        }
    }
}

/// Add one weighted, capped signal to a score.
fn term(
    score: &mut i64,
    reasons: &mut Vec<Reason>,
    signal: &'static str,
    weight: u32,
    count: u64,
    cap: u64,
    unit: &str,
) {
    if count == 0 {
        return;
    }
    let counted = count.min(cap);
    let delta = i64::from(weight).saturating_mul(i64::try_from(counted).unwrap_or(i64::MAX));
    *score = score.saturating_add(delta);
    reasons.push(Reason {
        signal,
        weight: i32::try_from(delta).unwrap_or(i32::MAX),
        detail: format!("{count} {unit}"),
    });
}

/// Subtract one weighted, capped signal from a score.
fn penalty(
    score: &mut i64,
    reasons: &mut Vec<Reason>,
    signal: &'static str,
    weight: u32,
    count: u64,
    cap: u64,
    unit: &str,
) {
    if count == 0 {
        return;
    }
    let counted = count.min(cap);
    let delta = i64::from(weight).saturating_mul(i64::try_from(counted).unwrap_or(i64::MAX));
    *score = score.saturating_sub(delta);
    reasons.push(Reason {
        signal,
        weight: i32::try_from(delta).map_or(i32::MIN, |value| -value),
        detail: format!("{count} {unit}"),
    });
}
