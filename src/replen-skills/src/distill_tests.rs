//! The miner's tests: what it proposes, what it refuses, and what it never
//! brings back.
//!
//! Every log here is built by hand, so the assertion is about the rule rather
//! than a fixture's prose. The one file-writing test stores a rejection and
//! reloads it, because "stored" means durable.

use std::fmt::Write as _;

use crate::replen_core::RunId;
use crate::replen_events::{Actor, Event, EventDraft, Json, Payload, Seq, Timestamp};
use crate::replen_testkit::TempDir;

use crate::replen_skills::session::{Facts, Judgement, REPL_TOOL, Recommendation, Risk, Subject};

use super::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A run id, from one letter so a test can name its tasks.
fn run(letter: char) -> RunId {
    let text = format!("run_0000000000000000000000000{letter}");
    RunId::parse(&text).unwrap_or_else(|error| panic!("the test run id must parse: {error}"))
}

/// A log built one fact at a time.
struct Log {
    events: Vec<Event>,
    seq: u64,
}

impl Log {
    fn new() -> Self {
        Self {
            events: Vec::new(),
            seq: 0,
        }
    }

    /// Append one cell: the start, and the finish the log pairs it with.
    fn cell(&mut self, run: RunId, code: &str) -> Seq {
        self.seq = self.seq.saturating_add(1);
        let started = match Seq::new(self.seq) {
            Ok(seq) => seq,
            Err(error) => panic!("the test log starts at one: {error}"),
        };
        let draft = EventDraft::new(
            Timestamp::from_millis(1_700_000_000_000 + i64::try_from(self.seq).unwrap_or(0)),
            Actor::Tool {
                tool: REPL_TOOL.to_owned(),
            },
            Payload::ToolCallStarted {
                run,
                tool: REPL_TOOL.to_owned(),
                arguments: Json::object([("code", Json::text(code))]).to_text(),
            },
        );
        self.events.push(draft.at(started));
        self.seq = self.seq.saturating_add(1);
        let finished = match Seq::new(self.seq) {
            Ok(seq) => seq,
            Err(error) => panic!("the test log starts at one: {error}"),
        };
        let draft = EventDraft::new(
            Timestamp::from_millis(1_700_000_000_000 + i64::try_from(self.seq).unwrap_or(0)),
            Actor::Tool {
                tool: REPL_TOOL.to_owned(),
            },
            Payload::ToolCallFinished {
                run,
                tool: REPL_TOOL.to_owned(),
                ok: true,
                summary: String::from("cell-1 ok <no value>"),
            },
        );
        self.events.push(draft.at(finished));
        started
    }
}

/// A helper that is worth distilling: two statements, no magic value, documented.
const NORMALIZE: &str = "\
def normalize(text):
    \"\"\"Normalise one line.\"\"\"
    stripped = text.strip()
    return stripped.lower()
";

/// A session that defines `normalize` and calls it three times across two tasks.
fn normalize_session() -> Definitions {
    let mut log = Log::new();
    log.cell(run('a'), NORMALIZE);
    log.cell(run('a'), "normalize(\"A\")\nnormalize(\"B\")\n");
    log.cell(run('b'), "normalize(\"C\")\n");
    Definitions::fold(&log.events)
}

/// The node named `name`, or a panic explaining it is absent.
fn node<'a>(report: &'a DistillReport, name: &str) -> &'a CandidateNode {
    report
        .candidate(name)
        .unwrap_or_else(|| panic!("`{name}` must be a candidate; got {:?}", report.candidates))
}

/// The rejection named `name`, or a panic explaining it is absent.
fn rejection<'a>(report: &'a DistillReport, name: &str) -> &'a Rejected {
    report
        .rejection(name)
        .unwrap_or_else(|| panic!("`{name}` must be rejected; got {:?}", report.rejected))
}

/// A candidate for a source that is not in any log, for the direct seam.
fn bare_candidate(name: &str) -> SessionCandidate {
    SessionCandidate {
        subject: Subject::Callable(name.to_owned()),
        provenance: vec![match Seq::new(1) {
            Ok(seq) => seq,
            Err(error) => panic!("position one must exist: {error}"),
        }],
        facts: Facts {
            call_sites: 2,
            cells: 2,
            tasks: 1,
            failures: 0,
            first: None,
            last: None,
            repeats: 0,
        },
        judgement: Judgement {
            score: 20,
            risk: Risk::Low,
            recommendation: Recommendation::Propose,
            reasons: Vec::new(),
        },
    }
}

#[test]
fn distill_a_reused_helper_becomes_a_skill_candidate_node() {
    let definitions = normalize_session();
    let report = mine(
        &definitions,
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    let candidate = node(&report, "normalize");

    assert_eq!(candidate.kind, SKILL_CANDIDATE);
    assert_eq!(candidate.id, "skill_candidate:normalize");
    assert_eq!(candidate.test, TestState::Untested);
    assert_eq!(candidate.calls, 3);
    assert!(candidate.score >= DistillPolicy::default().min_score);
    assert!(
        candidate
            .support
            .iter()
            .any(|reason| reason.signal == Signal::Reuse.as_str()),
        "the reuse signal must be reported: {:?}",
        candidate.support
    );
    assert!(
        candidate
            .support
            .iter()
            .any(|reason| reason.signal == Signal::Generality.as_str()),
        "the generality signal must be reported"
    );
    assert!(
        candidate.provenance.len() >= 2,
        "the defining cell and calls"
    );
    assert_eq!(
        candidate.labels(),
        [
            String::from("kind/skill_candidate"),
            String::from("risk/low"),
            String::from("test/untested"),
        ]
    );
    assert_eq!(report.found, 1);
    assert_eq!(report.candidates.len(), 1);
    assert_eq!(report.notice.text, "1 reusable helper found, 1 candidate");
}

#[test]
fn distill_is_deterministic_twice_over() {
    let definitions = normalize_session();
    let policy = DistillPolicy::default();
    let first = mine(
        &definitions,
        &policy,
        &MinerContext::new(),
        &Rejections::new(),
    );
    let second = mine(
        &definitions,
        &policy,
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert!(
        !first.candidates.is_empty(),
        "two empty reports would compare equal without proving determinism"
    );
    assert_eq!(first, second);
}

#[test]
fn distill_weights_are_configurable() {
    let definitions = normalize_session();
    let context = MinerContext::new();
    let rejections = Rejections::new();
    let light = mine(
        &definitions,
        &DistillPolicy {
            weights: DistillWeights {
                reuse: 0,
                ..DistillWeights::default()
            },
            min_score: 0,
            cap: DEFAULT_CAP,
        },
        &context,
        &rejections,
    );
    let heavy = mine(
        &definitions,
        &DistillPolicy {
            weights: DistillWeights {
                reuse: 40,
                ..DistillWeights::default()
            },
            min_score: 0,
            cap: DEFAULT_CAP,
        },
        &context,
        &rejections,
    );
    let light_score = node(&light, "normalize").score;
    let heavy_score = node(&heavy, "normalize").score;
    assert!(
        heavy_score > light_score,
        "moving the reuse weight must move the score: {light_score} vs {heavy_score}"
    );
}

#[test]
fn distill_risk_lowers_the_score_and_is_a_reason_against() {
    let policy = DistillPolicy::default();
    let context = MinerContext::new();
    let low = bare_candidate("normalize");
    let mut raised = low.clone();
    raised.judgement.risk = Risk::High;

    let low_assessment = assess(&low, NORMALIZE, None, &policy, &context);
    let Some(low_node) = low_assessment.candidate().cloned() else {
        panic!("a low-risk helper is a candidate");
    };
    let raised_assessment = assess(&raised, NORMALIZE, None, &policy, &context);
    let Some(raised_node) = raised_assessment.candidate().cloned() else {
        panic!("a high-risk helper is still a candidate, just cheaper");
    };

    assert!(
        raised_node.score < low_node.score,
        "higher risk must lower the score: {} vs {}",
        raised_node.score,
        low_node.score
    );
    assert!(
        low_node.against.is_empty(),
        "low risk adds no reason against: {:?}",
        low_node.against
    );
    assert!(
        raised_node
            .against
            .iter()
            .any(|reason| reason.signal == Signal::Risk.as_str()),
        "the risk penalty must be a reason against: {:?}",
        raised_node.against
    );
}

#[test]
fn distill_minimum_score_rejects_a_thin_helper() {
    let definitions = normalize_session();
    let report = mine(
        &definitions,
        &DistillPolicy {
            min_score: u32::MAX,
            ..DistillPolicy::default()
        },
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(report.candidates.len(), 0);
    assert_eq!(
        rejection(&report, "normalize").code,
        RejectionCode::BelowMinimum
    );
    assert_eq!(report.notice.text, "1 reusable helper found, 0 candidates");
}

#[test]
fn distill_dedupes_a_definition_and_its_repeated_cell() {
    let mut log = Log::new();
    log.cell(run('a'), NORMALIZE);
    log.cell(run('b'), NORMALIZE);
    log.cell(run('a'), "normalize(\"x\")\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(report.candidates.len(), 1, "the source is proposed once");
    assert_eq!(report.candidates[0].subject, "normalize");
    assert!(
        report
            .rejected
            .iter()
            .any(|rejected| rejected.code == RejectionCode::Duplicate),
        "the duplicate is recorded rather than silently dropped: {:?}",
        report.rejected
    );
}

#[test]
fn distill_rejects_a_one_line_wrapper() {
    let mut log = Log::new();
    log.cell(run('a'), "def double(value):\n    return value * 2\n");
    log.cell(run('a'), "double(1)\ndouble(2)\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(report.candidates.len(), 0);
    assert_eq!(
        rejection(&report, "double").code,
        RejectionCode::OneLineWrapper
    );
}

#[test]
fn distill_rejects_a_lambda() {
    let mut log = Log::new();
    let lambda = "f = lambda value: value + 2\n";
    log.cell(run('a'), lambda);
    log.cell(run('b'), lambda);
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(report.candidates.len(), 0, "a lambda is not a candidate");
    assert!(
        report
            .rejected
            .iter()
            .any(|rejected| rejected.code == RejectionCode::Lambda),
        "the lambda must be refused: {:?}",
        report.rejected
    );
}

#[test]
fn distill_rejects_a_live_object_from_the_session() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def lookup(key):\n    value = session.table(key)\n    return value\n",
    );
    log.cell(run('a'), "lookup(\"a\")\nlookup(\"b\")\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(rejection(&report, "lookup").code, RejectionCode::LiveObject);
}

#[test]
fn distill_rejects_a_hardcoded_absolute_path() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def load_notes():\n    handle = open(\"/home/ana/notes.txt\")\n    return handle\n",
    );
    log.cell(run('a'), "load_notes()\nload_notes()\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(
        rejection(&report, "load_notes").code,
        RejectionCode::AbsolutePath
    );
}

#[test]
fn distill_rejects_a_hardcoded_token() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def stamp():\n    value = \"sk-abcdef0123456789\"\n    return value\n",
    );
    log.cell(run('a'), "stamp()\nstamp()\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(rejection(&report, "stamp").code, RejectionCode::Credential);
}

#[test]
fn distill_rejects_a_credential_shaped_name_assigned_a_literal() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def login(password):\n    password = \"hunter2\"\n    return password\n",
    );
    log.cell(run('a'), "login(\"a\")\nlogin(\"b\")\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(rejection(&report, "login").code, RejectionCode::Credential);
}

#[test]
fn distill_rejects_a_hardcoded_email() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def contact():\n    address = \"ana@example.com\"\n    return address\n",
    );
    log.cell(run('a'), "contact()\ncontact()\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(rejection(&report, "contact").code, RejectionCode::Email);
}

#[test]
fn distill_rejects_eval_and_exec() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def run_code(source):\n    value = eval(source)\n    return value\n",
    );
    log.cell(run('a'), "run_code(\"1\")\nrun_code(\"2\")\n");
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(rejection(&report, "run_code").code, RejectionCode::EvalExec);
}

#[test]
fn distill_rejects_a_native_tool_duplicate() {
    let definitions = {
        let mut log = Log::new();
        log.cell(
            run('a'),
            "def read_file(path):\n    value = path.strip()\n    return value\n",
        );
        log.cell(run('a'), "read_file(\"a\")\nread_file(\"b\")\n");
        Definitions::fold(&log.events)
    };
    let report = mine(
        &definitions,
        &DistillPolicy::default(),
        &MinerContext::new().with_native_tools(["read_file"]),
        &Rejections::new(),
    );
    assert_eq!(
        rejection(&report, "read_file").code,
        RejectionCode::NativeToolDuplicate
    );
}

#[test]
fn distill_rejects_a_candidate_with_no_cell() {
    let mut candidate = bare_candidate("normalize");
    candidate.provenance.clear();
    let assessment = assess(
        &candidate,
        NORMALIZE,
        None,
        &DistillPolicy::default(),
        &MinerContext::new(),
    );
    let rejected = assessment.rejected().unwrap_or_else(|| {
        panic!("a candidate with no provenance cannot be accepted");
    });
    assert_eq!(rejected.code, RejectionCode::Untraceable);
}

#[test]
fn candidate_cap_keeps_the_best_n() -> TestResult {
    let mut definitions_code = String::new();
    let mut calls = String::new();
    for index in 0..12 {
        let _ = write!(
            definitions_code,
            "def helper_{index}(value):\n    adjusted = value + 2\n    return adjusted\n\n"
        );
        let _ = writeln!(calls, "helper_{index}(1)");
    }
    let mut log = Log::new();
    log.cell(run('a'), &definitions_code);
    log.cell(run('a'), &calls);
    let report = mine(
        &Definitions::fold(&log.events),
        &DistillPolicy {
            cap: 3,
            ..DistillPolicy::default()
        },
        &MinerContext::new(),
        &Rejections::new(),
    );
    assert_eq!(report.candidates.len(), 3, "the cap is three");
    assert_eq!(report.found, 12);
    assert_eq!(
        report
            .rejected
            .iter()
            .filter(|rejected| rejected.code == RejectionCode::OverCap)
            .count(),
        9
    );
    for pair in report.candidates.windows(2) {
        assert!(
            pair[0].score >= pair[1].score,
            "candidates are best first: {} then {}",
            pair[0].score,
            pair[1].score
        );
    }
    Ok(())
}

#[test]
fn distill_stores_a_rejection_and_does_not_resurface() -> TestResult {
    let definitions = normalize_session();
    let policy = DistillPolicy::default();
    let context = MinerContext::new();
    let mut rejections = Rejections::new();
    let _ = rejections.record("normalize", "it is specific to this project")?;

    let report = mine(&definitions, &policy, &context, &rejections);
    assert!(
        report.candidates.is_empty(),
        "a stored rejection must not resurface as a candidate"
    );
    assert!(
        report.rejection("normalize").is_none(),
        "a stored rejection is not re-derived as a new rejection either"
    );
    assert_eq!(
        rejections.reason("normalize"),
        Some("it is specific to this project")
    );

    let directory = TempDir::new("distill-rejections")?;
    let path = directory.path().join("rejections.toml");
    rejections.store(&path)?;
    let loaded = Rejections::load(&path)?;
    assert_eq!(loaded.reason("normalize"), rejections.reason("normalize"));
    let after = mine(&definitions, &policy, &context, &loaded);
    assert_eq!(after.candidates.len(), 0);
    Ok(())
}

#[test]
fn distill_rejection_needs_a_reason() {
    let mut rejections = Rejections::new();
    assert_eq!(
        rejections.record("normalize", "   "),
        Err(DistillError::EmptyReason)
    );
    assert_eq!(
        rejections.record("  ", "because"),
        Err(DistillError::EmptySubject)
    );
    assert!(rejections.is_empty());
}

#[test]
fn distill_session_notice_is_one_line() {
    let notice = SessionNotice::of(3, 1);
    assert_eq!(notice.text, "3 reusable helpers found, 1 candidate");
    assert_eq!(
        SessionNotice::of(4, 0).text,
        "4 reusable helpers found, 0 candidates"
    );
}

#[test]
fn distill_sequences_keep_the_provenance_they_were_drawn_from() {
    let mut log = Log::new();
    log.cell(run('a'), "x = 1\n");
    log.cell(run('b'), "x = 1\n");
    let definitions = Definitions::fold(&log.events);
    let report = mine(
        &definitions,
        &DistillPolicy::default(),
        &MinerContext::new(),
        &Rejections::new(),
    );
    // The repeated cell is a sequence candidate and carries provenance; the
    // property asserted here is the one the direct seam states: a node without
    // provenance is refused, and every mined node has provenance.
    for candidate in &report.candidates {
        assert_ne!(candidate.provenance.len(), 0);
    }
    assert_eq!(
        definitions.cells()[0].outcome,
        crate::replen_skills::session::Outcome::Ok
    );
}
