//! The improvement board: four stages per round, and a stopping rule.
//!
//! The plan board and this board solve the same problem: a work unit with
//! states, a measurement or a diff, a review, and a verdict. They are separate
//! documents because a self-improvement run must never move a plan item. The
//! plan board is `<marker>/todo/`; this one is `<marker>/improve/board.json` and nothing
//! in this module can name the other.
//!
//! # The four stages
//!
//! One stage per role, in order:
//!
//! | Stage | The role that produces it | What the record carries |
//! |---|---|---|
//! | [`Analysed`] | the analyst | the ledger digest the round started from |
//! | [`Proposed`] | the improver | the candidate's summary and the ledger entry it cites |
//! | [`Tested`] | the tester | the same-run pair on the frozen set |
//! | [`Verified`] | the verifier | `better`, `equal` or `worse` |
//!
//! The four are typestate parameters, not a string column: [`Round<Analysed>`]
//! has `propose`, [`Round<Proposed>`] has `test`, [`Round<Tested>`] has
//! `verify`, and a test cannot be reached before a proposal. The persisted
//! [`RoundRecord`] repeats the stage so a board on disk is checkable, and
//! [`Board::record`] refuses a record that skips a stage.
//!
//! # The stopping rule
//!
//! [`Ceiling`] caps the number of rounds, and two consecutive [`Verdict::Equal`]
//! rounds stop the loop where the ceiling would not: a loop that keeps trying
//! after two no-better answers is spending rounds to find a regression. The
//! streak is *consecutive* equals, so any other verdict ends it: `better`
//! resets it, and `worse` resets it too. `worse` does not stop the loop on its
//! own - it only means the next `equal` starts a new run - so a regression
//! between two equals buys the loop two more rounds rather than ending it.
//!
//! # What is not here
//!
//! No model call, no clock and no plan-board path. The round is driven by the
//! caller; this module only refuses an illegal transition and records the
//! legal one.

use std::fs;
use std::io;
use std::marker::PhantomData;
use std::path::Path;

use serde_json::{Map, Value, json};

use crate::replen_evals::analyst::Ledger;
use crate::replen_evals::improve::{
    Candidate, Commit, Comparison, ImproveError, Observation, Pair, Refusal, Side, Task, Tester,
    Verdict, Verifier, board_file, seal,
};

/// The schema the improvement board declares.
pub const BOARD_SCHEMA: &str = "replen.improve-board/1";

/// The default number of rounds the loop may run.
pub const DEFAULT_CEILING: u32 = 6;

/// One round's stage.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Stage {
    /// The ledger has been read and a round is open.
    Analysed,
    /// The improver has proposed a candidate.
    Proposed,
    /// The tester has measured old and new in one run.
    Tested,
    /// The verifier has returned a verdict.
    Verified,
}

impl Stage {
    /// Every stage, in order.
    pub const ALL: [Self; 4] = [Self::Analysed, Self::Proposed, Self::Tested, Self::Verified];

    /// The name the board document uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Analysed => "analysed",
            Self::Proposed => "proposed",
            Self::Tested => "tested",
            Self::Verified => "verified",
        }
    }

    /// The stage a wire name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|stage| stage.as_str() == text)
    }

    /// The stage that follows this one, if any.
    #[must_use]
    pub const fn next(self) -> Option<Self> {
        match self {
            Self::Analysed => Some(Self::Proposed),
            Self::Proposed => Some(Self::Tested),
            Self::Tested => Some(Self::Verified),
            Self::Verified => None,
        }
    }
}

/// Markers for the typestate round.
macro_rules! round_stage {
    ($($name:ident),+ $(,)?) => {
        $(
            #[doc = concat!("The [`Round`] typestate reached at [`Stage::", stringify!($name), "`].")]
            #[derive(Clone, Copy, Debug, PartialEq, Eq)]
            pub struct $name;
        )+
    };
}

round_stage!(Analysed, Proposed, Tested, Verified);

/// A reason the loop stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stop {
    /// Two consecutive rounds came back `equal`.
    TwoConsecutiveEqual,
    /// The round ceiling was reached.
    RoundCeiling,
}

impl Stop {
    /// The name the board document uses.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TwoConsecutiveEqual => "two-consecutive-equal",
            Self::RoundCeiling => "round-ceiling",
        }
    }

    /// The reason a wire name spells, if any.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "two-consecutive-equal" => Some(Self::TwoConsecutiveEqual),
            "round-ceiling" => Some(Self::RoundCeiling),
            _ => None,
        }
    }
}

/// The loop's round budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ceiling {
    max_rounds: u32,
}

impl Ceiling {
    /// A ceiling of `max_rounds` rounds.
    ///
    /// # Errors
    ///
    /// [`Refusal::Ceiling`] when `max_rounds` is zero: a loop allowed no rounds
    /// is a loop that cannot be asked a question, and accepting it would make
    /// the first round fail for a reason the caller did not write down.
    pub const fn new(max_rounds: u32) -> Result<Self, Refusal> {
        if max_rounds == 0 {
            return Err(Refusal::Ceiling { max_rounds });
        }
        Ok(Self { max_rounds })
    }

    /// The number of rounds the loop may run.
    #[must_use]
    pub const fn max_rounds(self) -> u32 {
        self.max_rounds
    }
}

impl Default for Ceiling {
    fn default() -> Self {
        Self {
            max_rounds: DEFAULT_CEILING,
        }
    }
}

/// One round as the board persists it.
///
/// The fields are public so a report reader can deserialize the document, but
/// [`Board::record`] validates every combination before a record is accepted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoundRecord {
    /// The round's number, starting at one.
    pub round: u32,
    /// The stage this record is at.
    pub stage: Stage,
    /// The digest of the ledger the round started from.
    pub ledger: String,
    /// The candidate's summary, when the stage has a candidate.
    pub candidate: Option<String>,
    /// The verdict, when the stage is verified.
    pub verdict: Option<Verdict>,
    /// The vector the verdict was reached from, rendered, when the stage is
    /// verified.
    ///
    /// A refused round keeps its numbers here: `equal` and `worse` land no
    /// report, so without this the next attempt would read a verdict with no
    /// measurement behind it. The rendered vector is the same text the
    /// comparison prints, so a board row and a report cannot disagree.
    pub numbers: Option<String>,
    /// The verifier's report path, when the round landed.
    pub report: Option<String>,
}

impl RoundRecord {
    const fn new(round: u32, stage: Stage, ledger: String) -> Self {
        Self {
            round,
            stage,
            ledger,
            candidate: None,
            verdict: None,
            numbers: None,
            report: None,
        }
    }

    fn to_json(&self) -> Value {
        let mut object = Map::new();
        object.insert(String::from("round"), json!(self.round));
        object.insert(
            String::from("stage"),
            Value::String(self.stage.as_str().to_owned()),
        );
        object.insert(String::from("ledger"), Value::String(self.ledger.clone()));
        object.insert(
            String::from("candidate"),
            self.candidate
                .as_ref()
                .map_or(Value::Null, |summary| Value::String(summary.clone())),
        );
        object.insert(
            String::from("verdict"),
            self.verdict.map_or(Value::Null, |verdict| {
                Value::String(verdict.as_str().to_owned())
            }),
        );
        object.insert(
            String::from("numbers"),
            self.numbers
                .as_ref()
                .map_or(Value::Null, |numbers| Value::String(numbers.clone())),
        );
        object.insert(
            String::from("report"),
            self.report
                .as_ref()
                .map_or(Value::Null, |report| Value::String(report.clone())),
        );
        Value::Object(object)
    }

    fn parse(value: &Value, path: &Path) -> Result<Self, ImproveError> {
        let object = value.as_object().ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: String::from("a round record is not an object"),
        })?;
        for key in object.keys() {
            if ![
                "round",
                "stage",
                "ledger",
                "candidate",
                "verdict",
                "numbers",
                "report",
            ]
            .contains(&key.as_str())
            {
                return Err(ImproveError::Set {
                    path: path.to_path_buf(),
                    reason: format!("a round record has unknown key `{key}`"),
                });
            }
        }
        let round = object
            .get("round")
            .and_then(Value::as_u64)
            .and_then(|round| u32::try_from(round).ok())
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("a round record has no numeric `round`"),
            })?;
        let stage = object
            .get("stage")
            .and_then(Value::as_str)
            .and_then(Stage::parse)
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("a round record has no known `stage`"),
            })?;
        let ledger = object
            .get("ledger")
            .and_then(Value::as_str)
            .filter(|ledger| !ledger.is_empty())
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("a round record has no `ledger` digest"),
            })?
            .to_owned();
        let candidate = optional_string(object.get("candidate"));
        let verdict = match object.get("verdict").and_then(Value::as_str) {
            Some(text) => Some(Verdict::parse(text).ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("a round record has unknown verdict `{text}`"),
            })?),
            None => None,
        };
        let numbers = optional_string(object.get("numbers"));
        let report = optional_string(object.get("report"));
        Ok(Self {
            round,
            stage,
            ledger,
            candidate,
            verdict,
            numbers,
            report,
        })
    }
}

/// Read an optional string field that a JSON `null` leaves absent.
fn optional_string(value: Option<&Value>) -> Option<String> {
    value.and_then(Value::as_str).map(str::to_owned)
}

/// The improvement board.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Board {
    ceiling: Ceiling,
    rounds: Vec<RoundRecord>,
    stopped: Option<Stop>,
}

impl Board {
    /// A board with `ceiling` and no rounds.
    #[must_use]
    pub const fn new(ceiling: Ceiling) -> Self {
        Self {
            ceiling,
            rounds: Vec::new(),
            stopped: None,
        }
    }

    /// Load `<marker>/improve/board.json` under `root`, or a fresh board when it is
    /// absent.
    ///
    /// The path is the constant [`board_file()`], never a plan-board path; a
    /// `<marker>/todo/board.json` is not read even when it exists.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the document is not this schema, and
    /// [`ImproveError::Io`] when it exists but cannot be read.
    pub fn load(root: &Path) -> Result<Self, ImproveError> {
        let path = root.join(board_file());
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Self::default()),
            Err(source) => return Err(ImproveError::Io { path, source }),
        };
        let value: Value = serde_json::from_str(&text).map_err(|error| ImproveError::Set {
            path: path.clone(),
            reason: error.to_string(),
        })?;
        Self::parse(&value, &path)
    }

    /// Parse a board document.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Set`] when the schema, the ceiling, a round or the stop
    /// reason is not one this build reads.
    pub fn parse(value: &Value, path: &Path) -> Result<Self, ImproveError> {
        let object = value.as_object().ok_or_else(|| ImproveError::Set {
            path: path.to_path_buf(),
            reason: String::from("the board is not an object"),
        })?;
        for key in object.keys() {
            if !["schema", "ceiling", "rounds", "stopped"].contains(&key.as_str()) {
                return Err(ImproveError::Set {
                    path: path.to_path_buf(),
                    reason: format!("the board has unknown key `{key}`"),
                });
            }
        }
        let schema = object
            .get("schema")
            .and_then(Value::as_str)
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("the board has no `schema`"),
            })?;
        if schema != BOARD_SCHEMA {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("schema is `{schema}`, not `{BOARD_SCHEMA}`"),
            });
        }
        let max_rounds = object
            .get("ceiling")
            .and_then(Value::as_u64)
            .and_then(|value| u32::try_from(value).ok())
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("the board has no numeric `ceiling`"),
            })?;
        let ceiling = Ceiling::new(max_rounds).map_err(ImproveError::Refused)?;
        let rounds = object
            .get("rounds")
            .and_then(Value::as_array)
            .ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("the board has no `rounds` array"),
            })?;
        let mut parsed = Vec::with_capacity(rounds.len());
        for record in rounds {
            parsed.push(RoundRecord::parse(record, path)?);
        }
        let stopped = match object.get("stopped").and_then(Value::as_str) {
            Some(text) => Some(Stop::parse(text).ok_or_else(|| ImproveError::Set {
                path: path.to_path_buf(),
                reason: format!("the board has unknown stop `{text}`"),
            })?),
            None => None,
        };
        let board = Self {
            ceiling,
            rounds: parsed,
            stopped,
        };
        board.validate_history(path)?;
        Ok(board)
    }

    /// The board document.
    #[must_use]
    pub fn to_json(&self) -> Value {
        json!({
            "schema": BOARD_SCHEMA,
            "ceiling": self.ceiling.max_rounds(),
            "rounds": self.rounds.iter().map(RoundRecord::to_json).collect::<Vec<_>>(),
            "stopped": self.stopped.map_or(Value::Null, |stop| Value::String(stop.as_str().to_owned())),
        })
    }

    /// Write the board to `<marker>/improve/board.json` under `root`.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Io`] when the directory or file cannot be written.
    pub fn write(&self, root: &Path) -> Result<(), ImproveError> {
        let path = root.join(board_file());
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| ImproveError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let mut text =
            serde_json::to_string_pretty(&self.to_json()).map_err(|error| ImproveError::Set {
                path: path.clone(),
                reason: error.to_string(),
            })?;
        text.push('\n');
        fs::write(&path, text).map_err(|source| ImproveError::Io { path, source })
    }

    /// The ceiling.
    #[must_use]
    pub const fn ceiling(&self) -> Ceiling {
        self.ceiling
    }

    /// Every record, in order.
    #[must_use]
    pub fn rounds(&self) -> &[RoundRecord] {
        &self.rounds
    }

    /// Why the loop stopped, if it has.
    #[must_use]
    pub const fn stopped(&self) -> Option<Stop> {
        self.stopped
    }

    /// The number of consecutive `equal` verdicts at the end of the board.
    #[must_use]
    pub fn consecutive_equals(&self) -> u32 {
        self.rounds
            .iter()
            .filter(|record| record.stage == Stage::Verified)
            .rev()
            .take_while(|record| record.verdict == Some(Verdict::Equal))
            .count()
            .try_into()
            .unwrap_or(u32::MAX)
    }

    /// The next round's number, or why the loop may not start one.
    ///
    /// # Errors
    ///
    /// [`Refusal::Stopped`] when the board has stopped,
    /// [`Refusal::Ceiling`] when the ceiling is reached, and [`Refusal::Round`]
    /// when the previous round is still in progress.
    pub fn may_begin(&self) -> Result<u32, Refusal> {
        if let Some(stop) = self.stopped {
            return Err(Refusal::Stopped {
                reason: stop.as_str().to_owned(),
            });
        }
        if let Some(last) = self.rounds.last()
            && last.stage != Stage::Verified
        {
            return Err(Refusal::Round {
                reason: format!("round {} is at `{}`", last.round, last.stage.as_str()),
            });
        }
        let started = u32::try_from(
            self.rounds
                .iter()
                .filter(|record| record.stage == Stage::Analysed)
                .count(),
        )
        .unwrap_or(u32::MAX);
        if started >= self.ceiling.max_rounds() {
            return Err(Refusal::Ceiling {
                max_rounds: self.ceiling.max_rounds(),
            });
        }
        Ok(self
            .rounds
            .last()
            .map_or(1, |last| last.round.saturating_add(1)))
    }

    /// Open a round from `ledger`, with `baseline` named as the instructions
    /// the candidate will be measured against.
    ///
    /// `baseline` is an opaque digest the caller computes from the current
    /// prompts, skills and configuration. It is recorded in the verifier's
    /// report so a later reader can tell which tree the old side came from.
    ///
    /// # Errors
    ///
    /// The refusals [`Self::may_begin`] returns, and [`Refusal::EmptyLedger`]
    /// when the ledger has no entries.
    pub fn begin(
        &mut self,
        ledger: &Ledger,
        baseline: impl Into<String>,
    ) -> Result<Round<Analysed>, Refusal> {
        let number = self.may_begin()?;
        let round = Round::new(number, ledger, baseline)?;
        self.record(round.record_at(Stage::Analysed))?;
        Ok(round)
    }

    /// Record one stage of one round.
    ///
    /// # Errors
    ///
    /// [`Refusal::Stage`] when the record skips a stage or repeats one,
    /// [`Refusal::Round`] when the round number is not the next one,
    /// [`Refusal::Stopped`] when the board has stopped, and [`Refusal::Ceiling`]
    /// when a new round would exceed the ceiling.
    pub fn record(&mut self, record: RoundRecord) -> Result<(), Refusal> {
        if let Some(stop) = self.stopped {
            return Err(Refusal::Stopped {
                reason: stop.as_str().to_owned(),
            });
        }
        let previous = self.rounds.last().cloned();
        match previous {
            None => {
                if record.round != 1 {
                    return Err(Refusal::Round {
                        reason: format!("the first record is round {}, not 1", record.round),
                    });
                }
                if record.stage != Stage::Analysed {
                    return Err(Refusal::Stage {
                        expected: Stage::Analysed.as_str().to_owned(),
                        found: record.stage.as_str().to_owned(),
                    });
                }
            }
            Some(last) if last.round == record.round => {
                if last.stage == Stage::Verified {
                    return Err(Refusal::Stage {
                        expected: String::from("a new round"),
                        found: String::from("another record in a verified round"),
                    });
                }
                let expected = last.stage.next().unwrap_or(Stage::Verified);
                if record.stage != expected {
                    return Err(Refusal::Stage {
                        expected: expected.as_str().to_owned(),
                        found: record.stage.as_str().to_owned(),
                    });
                }
                if record.ledger != last.ledger {
                    return Err(Refusal::Round {
                        reason: String::from("a round changed its ledger digest"),
                    });
                }
            }
            Some(last) => {
                if last.stage != Stage::Verified {
                    return Err(Refusal::Stage {
                        expected: Stage::Verified.as_str().to_owned(),
                        found: last.stage.as_str().to_owned(),
                    });
                }
                if record.round != last.round.saturating_add(1) {
                    return Err(Refusal::Round {
                        reason: format!("round {} follows round {}", record.round, last.round),
                    });
                }
                if record.stage != Stage::Analysed {
                    return Err(Refusal::Stage {
                        expected: Stage::Analysed.as_str().to_owned(),
                        found: record.stage.as_str().to_owned(),
                    });
                }
                let started = self
                    .rounds
                    .iter()
                    .filter(|record| record.stage == Stage::Analysed)
                    .count();
                if u32::try_from(started).unwrap_or(u32::MAX) >= self.ceiling.max_rounds() {
                    return Err(Refusal::Ceiling {
                        max_rounds: self.ceiling.max_rounds(),
                    });
                }
            }
        }
        Self::check_payload(&record)?;
        self.rounds.push(record);
        self.update_stop();
        Ok(())
    }

    /// Attach the verifier's report path to a verified round that landed.
    ///
    /// The verified record was written when the verifier answered; the landing
    /// is what learns the report's path, so it updates that record in place
    /// rather than appending a second `verified` record for one round.
    ///
    /// # Errors
    ///
    /// [`Refusal::Round`] when the last record is not the named verified round,
    /// and [`Refusal::NotBetter`] when that round's verdict is not `better`.
    pub fn attach_report(&mut self, round: u32, report: &str) -> Result<(), Refusal> {
        let Some(last) = self.rounds.last_mut() else {
            return Err(Refusal::Round {
                reason: String::from("the board holds no round to attach a report to"),
            });
        };
        if last.round != round || last.stage != Stage::Verified {
            return Err(Refusal::Round {
                reason: format!("round {round} is not the last verified record"),
            });
        }
        if last.verdict != Some(Verdict::Better) {
            return Err(Refusal::NotBetter {
                verdict: last.verdict.map_or("none", Verdict::as_str).to_owned(),
            });
        }
        last.report = Some(report.to_owned());
        Ok(())
    }

    /// Whether a record's optional fields match its stage.
    fn check_payload(record: &RoundRecord) -> Result<(), Refusal> {
        match record.stage {
            Stage::Analysed => {
                if record.candidate.is_some() || record.verdict.is_some() || record.report.is_some()
                {
                    return Err(Refusal::Round {
                        reason: String::from(
                            "an analysed record carries a candidate, verdict or report",
                        ),
                    });
                }
            }
            Stage::Proposed => {
                if record.candidate.is_none() {
                    return Err(Refusal::Round {
                        reason: String::from("a proposed record carries no candidate"),
                    });
                }
                if record.verdict.is_some() || record.report.is_some() {
                    return Err(Refusal::Round {
                        reason: String::from("a proposed record carries a verdict or report"),
                    });
                }
            }
            Stage::Tested => {
                if record.candidate.is_none() {
                    return Err(Refusal::Round {
                        reason: String::from("a tested record carries no candidate"),
                    });
                }
                if record.verdict.is_some() || record.report.is_some() {
                    return Err(Refusal::Round {
                        reason: String::from("a tested record carries a verdict or report"),
                    });
                }
            }
            Stage::Verified => {
                if record.candidate.is_none() {
                    return Err(Refusal::Round {
                        reason: String::from("a verified record carries no candidate"),
                    });
                }
                if record.verdict.is_none() {
                    return Err(Refusal::Round {
                        reason: String::from("a verified record carries no verdict"),
                    });
                }
                if record.report.is_some() && record.verdict != Some(Verdict::Better) {
                    return Err(Refusal::Round {
                        reason: String::from("only a better round carries a report"),
                    });
                }
            }
        }
        Ok(())
    }

    /// Recompute the stopping rule from the records just appended.
    fn update_stop(&mut self) {
        let equals = self.consecutive_equals();
        if equals >= 2 {
            self.stopped = Some(Stop::TwoConsecutiveEqual);
            return;
        }
        let started = self
            .rounds
            .iter()
            .filter(|record| record.stage == Stage::Analysed)
            .count();
        let last_verified = self
            .rounds
            .last()
            .is_some_and(|record| record.stage == Stage::Verified);
        if last_verified && u32::try_from(started).unwrap_or(u32::MAX) >= self.ceiling.max_rounds()
        {
            self.stopped = Some(Stop::RoundCeiling);
        }
    }

    /// Check every record in a loaded board against the same rules `record`
    /// applies.
    fn validate_history(&self, path: &Path) -> Result<(), ImproveError> {
        let mut drafted = Self {
            ceiling: self.ceiling,
            rounds: Vec::new(),
            stopped: None,
        };
        for record in &self.rounds {
            drafted
                .record(record.clone())
                .map_err(|refusal| ImproveError::Set {
                    path: path.to_path_buf(),
                    reason: refusal.to_string(),
                })?;
        }
        if drafted.stopped != self.stopped {
            return Err(ImproveError::Set {
                path: path.to_path_buf(),
                reason: String::from("the recorded stop does not follow from the rounds"),
            });
        }
        Ok(())
    }
}

/// One round, at the type-level stage its role has reached.
///
/// The stage marker is a type parameter, so a caller cannot test a candidate
/// before proposing one or verify a round before measuring it.
#[derive(Debug)]
pub struct Round<Kind> {
    number: u32,
    ledger: String,
    baseline: String,
    evidence: Vec<String>,
    candidate: Option<Candidate>,
    pair: Option<Pair>,
    comparison: Option<Comparison>,
    _stage: PhantomData<Kind>,
}

impl<Kind> Round<Kind> {
    /// The round's number.
    #[must_use]
    pub const fn number(&self) -> u32 {
        self.number
    }

    /// The ledger digest the round started from.
    #[must_use]
    pub fn ledger(&self) -> &str {
        &self.ledger
    }

    /// The baseline digest the round is measured against.
    #[must_use]
    pub fn baseline(&self) -> &str {
        &self.baseline
    }

    /// The candidate, once a stage has one.
    #[must_use]
    pub const fn candidate(&self) -> Option<&Candidate> {
        self.candidate.as_ref()
    }

    /// The verifier's answer, once the round has one.
    #[must_use]
    pub const fn comparison(&self) -> Option<Comparison> {
        self.comparison
    }

    /// The verdict, once the round has one.
    #[must_use]
    pub fn verdict(&self) -> Option<Verdict> {
        self.comparison.map(|comparison| comparison.verdict())
    }

    /// The record for the stage this round has reached.
    fn record_at(&self, stage: Stage) -> RoundRecord {
        let mut record = RoundRecord::new(self.number, stage, self.ledger.clone());
        record.candidate = self
            .candidate
            .as_ref()
            .map(|candidate| candidate.summary().to_owned());
        if stage == Stage::Verified {
            record.verdict = self.verdict();
            // A refused round lands no report, so the vector is the only record
            // of what refused it. Rendered from the same pair the verdict came
            // from, never from a second measurement.
            record.numbers = self
                .pair
                .as_ref()
                .map(|pair| crate::replen_evals::improve::holdout::vector_of(pair).render());
        }
        record
    }
}

impl Round<Analysed> {
    /// Open round `number` from `ledger`, measured against `baseline`.
    ///
    /// # Errors
    ///
    /// [`Refusal::EmptyLedger`] when the ledger has no entries; a round with
    /// nothing to improve from is a round that would invent a defect.
    pub fn new(number: u32, ledger: &Ledger, baseline: impl Into<String>) -> Result<Self, Refusal> {
        if ledger.is_empty() {
            return Err(Refusal::EmptyLedger);
        }
        let mut parts = Vec::with_capacity(ledger.entries().len() * 2);
        let mut evidence = Vec::with_capacity(ledger.entries().len());
        for entry in ledger.entries() {
            parts.push(entry.id.clone());
            parts.push(entry.count.to_string());
            evidence.push(entry.id.clone());
        }
        Ok(Self {
            number,
            ledger: seal(parts.iter().map(String::as_str)),
            baseline: baseline.into(),
            evidence,
            candidate: None,
            pair: None,
            comparison: None,
            _stage: PhantomData,
        })
    }

    /// Attach `candidate` and advance to proposed.
    ///
    /// Every ledger entry the candidate cites must be in the round's ledger;
    /// that is the candidate inheriting the analyst's "no finding without
    /// evidence" rule.
    ///
    /// # Errors
    ///
    /// [`Refusal::UnknownEvidence`] for an id the ledger does not hold.
    pub fn propose(
        self,
        board: &mut Board,
        candidate: Candidate,
    ) -> Result<Round<Proposed>, Refusal> {
        for id in candidate.evidence() {
            if !self.evidence.contains(id) {
                return Err(Refusal::UnknownEvidence { id: id.clone() });
            }
        }
        let round = Round {
            number: self.number,
            ledger: self.ledger,
            baseline: self.baseline,
            evidence: self.evidence,
            candidate: Some(candidate),
            pair: None,
            comparison: None,
            _stage: PhantomData,
        };
        board.record(round.record_at(Stage::Proposed))?;
        Ok(round)
    }
}

impl Round<Proposed> {
    /// Measure the baseline and the candidate on the frozen set.
    ///
    /// # Errors
    ///
    /// Whatever [`Tester::measure`] returns from the measurement callback.
    pub fn test<F>(
        self,
        board: &mut Board,
        tester: &Tester,
        run: F,
    ) -> Result<Round<Tested>, ImproveError>
    where
        F: FnMut(Side, &Task) -> Result<Observation, String>,
    {
        let candidate = self.candidate.as_ref().ok_or_else(|| {
            ImproveError::Refused(Refusal::Round {
                reason: String::from("a proposed round has no candidate"),
            })
        })?;
        let pair = tester.measure(&self.baseline, candidate, run)?;
        let round = Round {
            number: self.number,
            ledger: self.ledger,
            baseline: self.baseline,
            evidence: self.evidence,
            candidate: self.candidate,
            pair: Some(pair),
            comparison: None,
            _stage: PhantomData,
        };
        board
            .record(round.record_at(Stage::Tested))
            .map_err(ImproveError::Refused)?;
        Ok(round)
    }
}

impl Round<Tested> {
    /// Ask the verifier what the measured pair means, and record the answer.
    ///
    /// # Errors
    ///
    /// [`Refusal::Round`] when the board refuses the verified record.
    pub fn verify(
        self,
        board: &mut Board,
        verifier: &Verifier,
    ) -> Result<Round<Verified>, Refusal> {
        let comparison = self.pair.as_ref().map(|pair| verifier.compare(pair));
        let round = Round {
            number: self.number,
            ledger: self.ledger,
            baseline: self.baseline,
            evidence: self.evidence,
            candidate: self.candidate,
            pair: self.pair,
            comparison,
            _stage: PhantomData,
        };
        board.record(round.record_at(Stage::Verified))?;
        Ok(round)
    }
}

impl Round<Verified> {
    /// The measured pair.
    #[must_use]
    pub const fn pair(&self) -> Option<&Pair> {
        self.pair.as_ref()
    }

    /// Land this round as a commit carrying the verifier's report.
    ///
    /// Only a `better` verdict reaches the landing; `equal` and `worse` return
    /// [`Refusal::NotBetter`] and commit nothing.
    ///
    /// # Errors
    ///
    /// [`ImproveError::Refused`] for a non-better verdict, a drifted file or an
    /// agent declaration; [`ImproveError::Io`] for a write; and
    /// [`ImproveError::Git`] when git refuses the commit.
    pub fn land(self, root: &Path, board: &mut Board) -> Result<Commit, ImproveError> {
        crate::replen_evals::improve::landing::land(&self, root, board)
    }

    /// Record this round as rejected: `equal` or `worse`, with no commit.
    ///
    /// The verified record is already on the board, because [`Round::verify`]
    /// writes each stage as it is reached. The caller decides when the board
    /// file is written and committed; a landing writes it in a follow-up commit,
    /// and a rejected round is a real result the loop should not lose.
    ///
    /// # Errors
    ///
    /// The refusals [`Board::record`] returns.
    pub fn close(self, _board: &mut Board) -> Result<Closed, Refusal> {
        let verdict = self.verdict().ok_or_else(|| Refusal::Round {
            reason: String::from("a verified round has no verdict"),
        })?;
        Ok(Closed {
            verdict,
            applied: false,
        })
    }

    /// The record for this round's verified stage.
    #[must_use]
    pub fn record(&self) -> RoundRecord {
        let mut record = RoundRecord::new(self.number, Stage::Verified, self.ledger.clone());
        record.candidate = self
            .candidate
            .as_ref()
            .map(|candidate| candidate.summary().to_owned());
        record.verdict = self.verdict();
        record
    }
}

/// The result of closing a verified round without landing it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Closed {
    verdict: Verdict,
    applied: bool,
}

impl Closed {
    /// The verdict the round closed on.
    #[must_use]
    pub const fn verdict(self) -> Verdict {
        self.verdict
    }

    /// Whether a candidate was applied. A closed round is always `false`; a
    /// landed one returns [`crate::replen_evals::improve::Commit`] instead.
    #[must_use]
    pub const fn applied(self) -> bool {
        self.applied
    }
}

#[cfg(test)]
mod tests {
    use super::{Ceiling, Stage, Stop};

    #[test]
    fn improve_a_ceiling_of_zero_is_refused() {
        assert!(Ceiling::new(0).is_err());
        assert_eq!(Ceiling::new(2).map(Ceiling::max_rounds), Ok(2),);
    }

    #[test]
    fn improve_stage_order_is_closed() {
        assert_eq!(Stage::Analysed.next(), Some(Stage::Proposed));
        assert_eq!(Stage::Verified.next(), None);
        assert_eq!(Stage::parse("tested"), Some(Stage::Tested));
        assert_eq!(Stage::parse("merged"), None);
        assert_eq!(Stop::parse("round-ceiling"), Some(Stop::RoundCeiling));
    }
}
