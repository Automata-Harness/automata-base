//! The fold's tests: what the log says, and what it does not.
//!
//! Every test here builds its log by hand rather than from a recorded session,
//! so the assertion is about the rule and not about a fixture's prose. The two
//! exceptions are the ones that need a directory: a catalog that must refuse a
//! candidate, which needs a `SKILL.toml` on disk, and nothing else.

use crate::replen_core::RunId;
use crate::replen_events::{Actor, Event, EventDraft, Json, Payload, Seq, Timestamp};
use crate::replen_testkit::TempDir;

use std::fmt::Write as _;

use super::*;
use crate::replen_skills::catalog::{Catalog, Layers};

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A run id, from one letter so a test can name its tasks.
fn run(letter: char) -> RunId {
    let text = format!("run_0000000000000000000000000{letter}");
    match RunId::parse(&text) {
        Ok(run) => run,
        Err(error) => panic!("the test run id must parse: {error}"),
    }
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

    /// Append one fact, at the next position.
    fn push(&mut self, payload: Payload) -> Seq {
        self.seq = self.seq.saturating_add(1);
        let seq = match Seq::new(self.seq) {
            Ok(seq) => seq,
            Err(error) => panic!("the test log starts at one: {error}"),
        };
        let draft = EventDraft::new(
            Timestamp::from_millis(1_700_000_000_000 + i64::try_from(self.seq).unwrap_or(0)),
            Actor::Tool {
                tool: REPL_TOOL.to_owned(),
            },
            payload,
        );
        self.events.push(draft.at(seq));
        seq
    }

    /// Append one cell: the start, and the finish the log pairs it with.
    fn cell(&mut self, run: RunId, code: &str) -> Seq {
        self.cell_with(run, code, "cell-1 ok <no value>")
    }

    /// Append one cell with the digest the kernel wrote for it.
    fn cell_with(&mut self, run: RunId, code: &str, summary: &str) -> Seq {
        let started = self.push(Payload::ToolCallStarted {
            run,
            tool: REPL_TOOL.to_owned(),
            arguments: Json::object([("code", Json::text(code))]).to_text(),
        });
        self.push(Payload::ToolCallFinished {
            run,
            tool: REPL_TOOL.to_owned(),
            ok: !summary.contains("error"),
            summary: summary.to_owned(),
        });
        started
    }
}

/// The cell a realistic session opens with: three definitions, one of which
/// closes over a module-level name and one of which reaches the host.
const FIRST: &str = "\
import os
import json as js

SCALE = 3

def scaled(value):
    \"\"\"Multiply by the session's scale.\"\"\"
    return value * SCALE

def load(path: str) -> dict:
    with open(path) as handle:
        return js.load(handle)

def unused(argument):
    return argument
";

/// The second cell: two calls to one helper and one to another.
const SECOND: &str = "\
scaled(1)
scaled(2)
load(\"notes.json\")
";

/// A session with twenty definitions, which is the item's evidence.
fn twenty_definitions() -> String {
    let mut code = String::new();
    for index in 0..20 {
        let _ = write!(
            code,
            "def helper_{index}(value):\n    return value + {index}\n\n"
        );
    }
    code
}

/// One session, three cells across two tasks.
fn session_log() -> Log {
    let mut log = Log::new();
    log.cell(run('a'), FIRST);
    log.cell(run('a'), SECOND);
    log.cell(run('b'), "scaled(3)\n");
    log
}

/// The callable named `name`.
fn callable<'a>(definitions: &'a Definitions, name: &str) -> &'a Callable {
    definitions
        .callables()
        .iter()
        .find(|callable| callable.name == name)
        .unwrap_or_else(|| panic!("the session must have defined `{name}`"))
}

/// The candidate named `name`.
fn candidate<'a>(candidates: &'a [Candidate], name: &str) -> &'a Candidate {
    candidates
        .iter()
        .find(|candidate| candidate.subject.name() == name)
        .unwrap_or_else(|| panic!("`{name}` must be a candidate"))
}

/// The reason a signal contributed to a judgement.
fn reason<'a>(judged: &'a Candidate, signal: &str) -> &'a Reason {
    judged
        .judgement
        .reasons
        .iter()
        .find(|reason| reason.signal == signal)
        .unwrap_or_else(|| panic!("the `{signal}` signal must be reported"))
}

/// A log position, for an assertion.
fn seq(value: u64) -> Seq {
    match Seq::new(value) {
        Ok(seq) => seq,
        Err(error) => panic!("a test position must be at least one: {error}"),
    }
}

#[test]
fn defs_cell_records_what_the_log_carries() {
    let mut log = Log::new();
    let started = log.cell(run('a'), FIRST);
    let definitions = Definitions::fold(&log.events);

    assert_eq!(definitions.cells().len(), 1);
    let cell = &definitions.cells()[0];
    assert_eq!(cell.seq, started);
    assert_eq!(cell.run, run('a'));
    assert_eq!(cell.finished, Some(seq(2)));
    assert_eq!(cell.outcome, Outcome::Ok);
    assert_eq!(cell.hash.len(), 64, "the source hash is a blake3 digest");
    assert_eq!(cell.lines, 15);
    assert_eq!(cell.imports, ["json", "os"]);
    assert_eq!(cell.definitions, ["scaled", "load", "unused"]);
    assert_eq!(
        cell.bound,
        ["SCALE", "js", "load", "os", "scaled", "unused"]
    );
    assert!(cell.rebound.is_empty(), "the first cell rebinds nothing");
    assert_eq!(cell.syntax_errors, 0);
}

#[test]
fn defs_a_session_lists_every_definition_it_made() {
    let mut log = Log::new();
    log.cell(run('a'), &twenty_definitions());
    log.cell(
        run('a'),
        "helper_0(1)\nhelper_0(2)\nhelper_0(3)\nhelper_7(4)\n",
    );
    let definitions = Definitions::fold(&log.events);

    assert_eq!(definitions.callables().len(), 20);
    let names: Vec<&str> = definitions
        .callables()
        .iter()
        .map(|callable| callable.name.as_str())
        .collect();
    let mut expected: Vec<String> = (0..20).map(|index| format!("helper_{index}")).collect();
    expected.sort();
    let mut sorted = names.clone();
    sorted.sort_unstable();
    assert_eq!(sorted, expected, "every definition is listed, once");

    assert_eq!(callable(&definitions, "helper_0").call_sites(), 3);
    assert_eq!(callable(&definitions, "helper_7").call_sites(), 1);
    assert_eq!(callable(&definitions, "helper_3").call_sites(), 0);
    for callable in definitions.callables() {
        assert!(
            callable.free.is_empty(),
            "`value` is a parameter and a literal is not a name: {}",
            callable.free.join(",")
        );
    }
}

#[test]
fn defs_free_variables_are_reported_not_hidden() {
    let definitions = Definitions::fold(&session_log().events);

    // `scaled` reads `SCALE`, which the cell bound rather than passed.
    let scaled = callable(&definitions, "scaled");
    assert_eq!(scaled.free, ["SCALE"]);
    assert_eq!(scaled.effect, Effect::Session);
    assert_eq!(scaled.signature, "(value)");
    assert_eq!(
        scaled.docstring.as_deref(),
        Some("Multiply by the session's scale.")
    );

    // `load` reads the module it imported, which is free in the same sense.
    let load = callable(&definitions, "load");
    assert_eq!(load.free, ["js"]);
    assert_eq!(load.effect, Effect::Host);
    assert_eq!(load.signature, "(path: str) -> dict");
    assert_eq!(load.annotations, ["path: str", "-> dict"]);

    // `unused` reads nothing from outside itself.
    let unused = callable(&definitions, "unused");
    assert_eq!(unused.free.len(), 0);
    assert_eq!(unused.effect, Effect::Pure);
}

#[test]
fn defs_a_dependency_is_a_free_name_this_session_defined() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def inner(value):\n    return value\n\ndef outer(value):\n    return inner(value)\n",
    );
    let definitions = Definitions::fold(&log.events);

    let outer = callable(&definitions, "outer");
    assert_eq!(outer.free, ["inner"], "the name it reads from the cell");
    assert_eq!(
        outer.dependencies,
        ["inner"],
        "a free name this session defined is a dependency"
    );
    assert_eq!(callable(&definitions, "inner").dependencies.len(), 0);
}

#[test]
fn defs_source_is_registered_not_inspected() {
    let definitions = Definitions::fold(&session_log().events);
    let scaled = callable(&definitions, "scaled");

    // The source is retrievable by hash, from the fold, with no live object.
    assert_eq!(definitions.source(&scaled.segment.hash), Some(FIRST));
    let Some(segment) = definitions.source_of(scaled) else {
        panic!("the segment must resolve");
    };
    assert!(
        segment.starts_with("def scaled(value):"),
        "the segment must start at the definition: {segment}"
    );
    assert!(
        segment.contains("return value * SCALE"),
        "the segment must hold the body: {segment}"
    );
    assert!(
        !segment.contains("def load"),
        "the segment must stop at the next definition: {segment}"
    );
    assert_eq!(scaled.segment.first_line, 6);
    assert_eq!(scaled.segment.last_line, 8);
}

#[test]
fn defs_names_bound_and_rebound_are_recorded() {
    let mut log = Log::new();
    log.cell(run('a'), "SCALE = 3\n");
    log.cell(run('a'), "SCALE = 4\nTOTAL = SCALE\n");
    let definitions = Definitions::fold(&log.events);

    let cells = definitions.cells();
    assert_eq!(cells[0].bound, ["SCALE"]);
    assert_eq!(cells[0].rebound.len(), 0);
    assert_eq!(cells[1].bound, ["SCALE", "TOTAL"]);
    assert_eq!(
        cells[1].rebound,
        ["SCALE"],
        "the second binding is a rebind"
    );
}

#[test]
fn defs_call_sites_are_counted_across_cells_and_tasks() {
    let definitions = Definitions::fold(&session_log().events);
    let scaled = callable(&definitions, "scaled");

    assert_eq!(
        scaled.call_sites(),
        3,
        "two call sites in one cell, one in another"
    );
    assert_eq!(scaled.cells(), 2);
    assert_eq!(scaled.tasks(), 2, "the third site is in a second task");
    assert_eq!(scaled.failures(), 0);
    assert_eq!(scaled.sites[0].line, 1);
    assert_eq!(scaled.sites[1].line, 2);

    let load = callable(&definitions, "load");
    assert_eq!(load.call_sites(), 1);
    assert_eq!(load.tasks(), 1);
}

#[test]
fn call_sites_count_a_loop_body_once() {
    // A call site is a syntactic occurrence, not an execution. This cell calls
    // `f` a thousand times; the log records the cell's source once, the parser
    // finds one `call` node, and so the fold reports one site. The count is
    // named `call_sites` for exactly this reason: an execution count is not in
    // the log, and a thousand here would be a number nothing measured.
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def f(value):\n    return value\n\nfor _ in range(1000):\n    f(1)\n",
    );
    let definitions = Definitions::fold(&log.events);
    let f = callable(&definitions, "f");

    assert_eq!(f.call_sites(), 1, "one site, however many executions");
    assert_eq!(f.cells(), 1);
    assert_eq!(f.tasks(), 1);
    assert_eq!(f.sites.len(), 1);
    assert_eq!(f.sites[0].line, 5, "the site is the call inside the loop");

    let candidates = definitions.candidates(&Policy::default());
    let judged = candidate(&candidates, "f");
    assert_eq!(judged.facts.call_sites, 1);
    assert_eq!(
        reason(judged, "reuse").weight,
        3,
        "one site at three points"
    );
}

#[test]
fn call_sites_count_a_re_run_cell_once() {
    // The same source, logged twice: one cell the session ran again, so two
    // cell records and one place. A count that grew here would be a repetition
    // count wearing the name of a place count, which is the one thing the name
    // `call_sites` exists to prevent.
    let code = "def f(value):\n    return value\n\nf(1)\n";
    let mut log = Log::new();
    log.cell(run('a'), code);
    log.cell(run('a'), code);
    let definitions = Definitions::fold(&log.events);
    let f = callable(&definitions, "f");

    assert_eq!(f.call_sites(), 1, "one place, however many times it ran");
    assert_eq!(f.sites.len(), 2, "two cell records of that one place");
    assert_eq!(f.cells(), 2, "two cells did contain it");
    assert_eq!(f.tasks(), 1);

    let candidates = definitions.candidates(&Policy::default());
    let judged = candidate(&candidates, "f");
    assert_eq!(judged.facts.call_sites, 1);
    assert_eq!(
        reason(judged, "reuse").weight,
        3,
        "one place at three points, not two"
    );
    assert!(
        !judged
            .judgement
            .reasons
            .iter()
            .any(|it| it.signal == "repetition"),
        "a re-run is not the callable's repetition as well as its reuse"
    );

    // The re-run is a fact, and the log carries it: on the source.
    let Some(sequence) = candidates
        .iter()
        .find(|candidate| matches!(candidate.subject, Subject::Sequence(_)))
    else {
        panic!("a source the session ran twice must be a candidate");
    };
    assert_eq!(sequence.facts.repeats, 2, "the re-run lives here");
    assert_eq!(
        reason(sequence, "repetition").weight,
        10,
        "two runs at five points each"
    );
}

#[test]
fn call_sites_a_re_run_failure_is_one_place() {
    // A place recorded twice, once in a cell that raised, is one failed place:
    // `failures` counts places the way `call_sites` does, so it can never
    // report more failures than there are sites.
    let code = "def divide(value):\n    return 10 / value\n\ndivide(0)\n";
    let mut log = Log::new();
    log.cell(run('a'), code);
    log.cell_with(
        run('a'),
        code,
        "cell-2 error ZeroDivisionError: division by zero",
    );
    let definitions = Definitions::fold(&log.events);
    let divide = callable(&definitions, "divide");

    assert_eq!(divide.call_sites(), 1);
    assert_eq!(divide.failures(), 1, "one place, not two cell records");
    let candidates = definitions.candidates(&Policy::default());
    assert_eq!(candidate(&candidates, "divide").facts.failures, 1);
}

#[test]
fn defs_a_failed_call_is_attributed_to_its_cell() {
    let mut log = Log::new();
    log.cell(run('a'), "def divide(value):\n    return 10 / value\n");
    log.cell_with(
        run('a'),
        "divide(0)\n",
        "cell-2 error ZeroDivisionError: division by zero",
    );
    let definitions = Definitions::fold(&log.events);

    let divide = callable(&definitions, "divide");
    assert_eq!(divide.failures(), 1);
    assert_eq!(
        definitions.cells()[1].outcome,
        Outcome::Error {
            kind: Some(String::from("ZeroDivisionError"))
        },
        "the class is kept and the message, which carries the value, is not"
    );
}

#[test]
fn defs_a_finish_without_a_start_is_not_a_cell() {
    let mut log = Log::new();
    log.push(Payload::ToolCallFinished {
        run: run('a'),
        tool: REPL_TOOL.to_owned(),
        ok: true,
        summary: String::from("cell-9 ok 1"),
    });
    let definitions = Definitions::fold(&log.events);
    assert_eq!(definitions.cells().len(), 0);
    assert!(definitions.is_empty());
}

#[test]
fn defs_a_repl_call_without_source_is_refused_not_invented() {
    let mut log = Log::new();
    log.push(Payload::ToolCallStarted {
        run: run('a'),
        tool: REPL_TOOL.to_owned(),
        arguments: String::from(r#"{"command":"x"}"#),
    });
    let definitions = Definitions::fold(&log.events);
    assert_eq!(definitions.cells().len(), 0);
    assert_eq!(definitions.cost().refused, 1);
}

#[test]
fn defs_another_tool_is_not_a_cell() {
    let mut log = Log::new();
    log.push(Payload::ToolCallStarted {
        run: run('a'),
        tool: String::from("fs.read"),
        arguments: String::from(r#"{"path":"notes.md"}"#),
    });
    log.push(Payload::ToolCallFinished {
        run: run('a'),
        tool: String::from("fs.read"),
        ok: true,
        summary: String::from("12 lines"),
    });
    let definitions = Definitions::fold(&log.events);
    assert_eq!(definitions.cells().len(), 0);
    assert_eq!(definitions.cost().refused, 0);
}

#[test]
fn defs_a_syntax_error_is_counted_not_fatal() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def good(value):\n    return value\n\ndef broken(:\n",
    );
    let definitions = Definitions::fold(&log.events);
    let cell = &definitions.cells()[0];
    assert!(
        cell.syntax_errors > 0,
        "a cell that does not parse must say so"
    );
    assert_eq!(
        cell.definitions,
        ["good"],
        "the definitions before the break are still definitions"
    );
}

#[test]
fn defs_instrumentation_cost_is_measured() {
    // Twenty cells, two distinct sources: the parser must run twice, which is
    // the whole of the instrumentation cost this module pays.
    let alpha = "def alpha(value):\n    return value\n";
    let beta = "def beta(value):\n    return value\n";
    let mut log = Log::new();
    for _ in 0..10 {
        log.cell(run('a'), alpha);
        log.cell(run('a'), beta);
    }
    let definitions = Definitions::fold(&log.events);
    let cost = definitions.cost();

    assert_eq!(cost.cells, 20);
    assert_eq!(cost.sources, 2);
    assert_eq!(cost.parses, 2, "a repeated source is parsed once");
    assert_eq!(cost.unparsed, 0);
    assert!(cost.parses <= cost.sources);
    assert_eq!(cost.bytes, (alpha.len() + beta.len()) as u64);
}

#[test]
fn scoring_is_deterministic_twice_over() {
    let log = session_log();
    let policy = Policy::default();
    let first = Definitions::fold(&log.events);
    let second = Definitions::fold(&log.events);

    assert_eq!(first, second, "two folds of one log are one value");
    let left = first.candidates(&policy);
    let right = second.candidates(&policy);
    assert_eq!(left, right, "the same log scores the same, twice");
    for (left, right) in left.iter().zip(right.iter()) {
        assert_eq!(left.judgement.score, right.judgement.score);
        assert_eq!(left.judgement.reasons, right.judgement.reasons);
    }

    // The order is total: score descending, then the subject's name. A tie is
    // broken by the name and never by discovery order.
    for pair in left.windows(2) {
        let (higher, lower) = (&pair[0], &pair[1]);
        assert!(
            higher.judgement.score > lower.judgement.score
                || (higher.judgement.score == lower.judgement.score
                    && higher.subject.name() < lower.subject.name()),
            "the candidates are not totally ordered"
        );
    }

    // And it does not depend on the policy instance, only on its values.
    let rebuilt = Policy {
        weights: Weights::default(),
        min_score: 8,
    };
    assert_eq!(left, first.candidates(&rebuilt));
}

#[test]
fn scoring_ranks_reuse_above_a_one_off() {
    let definitions = Definitions::fold(&session_log().events);
    let candidates = definitions.candidates(&Policy::default());

    let scaled = candidate(&candidates, "scaled");
    let unused = candidate(&candidates, "unused");

    assert!(
        scaled.judgement.score > unused.judgement.score,
        "a helper called three times outranks one never called"
    );
    assert_eq!(scaled.judgement.recommendation, Recommendation::Propose);
    assert_eq!(unused.judgement.recommendation, Recommendation::Reject);
    assert!(
        unused.judgement.score > 0,
        "a body scores, and the refusal is a separate answer"
    );
    assert!(
        unused
            .judgement
            .reasons
            .iter()
            .any(|reason| reason.signal == "unused"),
        "a rejected candidate says why"
    );

    let reuse = reason(scaled, "reuse");
    assert_eq!(reuse.weight, 9, "three call sites at three points each");
    assert_eq!(reuse.detail, "3 call sites in the log");
}

#[test]
fn scoring_a_repeated_cell_is_counted() {
    let mut log = Log::new();
    let code = "def twice(value):\n    return value * 2\n";
    log.cell(run('a'), code);
    log.cell(run('a'), code);
    log.cell(run('b'), code);
    let definitions = Definitions::fold(&log.events);

    assert_eq!(definitions.repeats().len(), 1);
    let repeat = &definitions.repeats()[0];
    assert_eq!(repeat.count(), 3, "the log ran this source three times");
    assert_eq!(repeat.cells.len(), 3);

    let candidates = definitions.candidates(&Policy::default());
    let Some(sequence) = candidates
        .iter()
        .find(|candidate| matches!(candidate.subject, Subject::Sequence(_)))
    else {
        panic!("a repeated source must be a candidate");
    };
    assert_eq!(sequence.facts.repeats, 3, "the count is a fact");
    assert_eq!(sequence.facts.cells, 3);
    assert_eq!(sequence.facts.tasks, 2);
    assert_eq!(sequence.facts.call_sites, 0, "a sequence has no call sites");
    assert_eq!(
        sequence.provenance.len(),
        6,
        "three starts and three finishes"
    );
}

#[test]
fn scoring_risk_is_separate_from_popularity() {
    let mut log = Log::new();
    log.cell(
        run('a'),
        "def spill(path, text):\n    with open(path, \"w\") as handle:\n        handle.write(text)\n",
    );
    for _ in 0..10 {
        log.cell(run('a'), "spill(\"out.txt\", \"x\")\n");
    }
    let definitions = Definitions::fold(&log.events);
    let candidates = definitions.candidates(&Policy::default());
    let spill = candidate(&candidates, "spill");

    assert!(spill.judgement.score > 0, "it is used, and it scores");
    assert_eq!(spill.judgement.risk, Risk::High, "it reaches the host");
    assert_eq!(
        spill.judgement.recommendation,
        Recommendation::Reject,
        "a high risk rejects a candidate whatever its score says"
    );
    let host = reason(spill, "host");
    assert_eq!(host.weight, -6);
}

#[test]
fn scoring_captures_no_argument_or_return() {
    let mut log = Log::new();
    log.cell(run('a'), "def compute(value):\n    return value + 1000\n");
    log.cell_with(run('a'), "compute(1)\n", "cell-2 ok 1001");
    let definitions = Definitions::fold(&log.events);

    let debug = format!("{definitions:?}");
    assert!(
        debug.contains("compute(1)"),
        "the call's own source is the cell's text, which the fold keeps"
    );
    assert!(
        !debug.contains("1001"),
        "a returned value must not be captured: the digest is dropped, not kept"
    );
    assert!(
        !debug.contains("cell-2 ok"),
        "the cell's digest must not be kept either"
    );

    let candidates = definitions.candidates(&Policy::default());
    let debug = format!("{candidates:?}");
    assert!(
        !debug.contains("1001"),
        "no candidate carries a return value"
    );
}

#[test]
fn candidate_names_the_events_it_came_from() {
    let log = session_log();
    let definitions = Definitions::fold(&log.events);
    let candidates = definitions.candidates(&Policy::default());
    let scaled = candidate(&candidates, "scaled");

    // The definition and both cells that called it, each with its finish.
    let expected: Vec<Seq> = (1..=6).map(seq).collect();
    assert_eq!(scaled.provenance, expected);
    let known: Vec<Seq> = log.events.iter().map(|event| event.seq).collect();
    for seq in &scaled.provenance {
        assert!(
            known.contains(seq),
            "a provenance position must be a position in the log"
        );
    }
    assert_eq!(scaled.facts.first, Some(seq(1)));
    assert_eq!(scaled.facts.last, Some(seq(5)));
}

#[test]
fn candidate_line_reports_call_sites_risk_and_state() {
    let definitions = Definitions::fold(&session_log().events);
    let candidates = definitions.candidates(&Policy::default());
    let line = candidate(&candidates, "scaled").line();
    assert_eq!(
        line, "scaled call_sites=3 cells=2 tasks=2 score=25 risk=medium propose",
        "the pane's line is the facts and the judgement, labelled"
    );
    let load = candidate(&candidates, "load").line();
    assert!(
        load.ends_with("risk=high reject"),
        "a candidate that reaches the host says so: {load}"
    );
}

#[test]
fn candidate_facts_are_separate_from_judgement() {
    let definitions = Definitions::fold(&session_log().events);
    let strict = definitions.candidates(&Policy {
        weights: Weights::default(),
        min_score: 8,
    });
    let lenient = definitions.candidates(&Policy {
        weights: Weights {
            call: 30,
            ..Weights::default()
        },
        min_score: 8,
    });

    // The same log, the same facts; only the judgement moves. `scaled` is the
    // candidate whose score depends on the weight of a call site.
    let scaled = |candidates: &[Candidate]| -> Candidate {
        candidates
            .iter()
            .find(|candidate| candidate.subject.name() == "scaled")
            .map_or_else(|| panic!("scaled must be a candidate"), Clone::clone)
    };
    let strict = scaled(&strict);
    let lenient = scaled(&lenient);
    assert_eq!(
        strict.facts, lenient.facts,
        "facts do not depend on weights"
    );
    assert_eq!(strict.provenance, lenient.provenance);
    assert!(
        lenient.judgement.score > strict.judgement.score,
        "the judgement is what the weights decide"
    );
}

#[test]
fn candidate_is_not_a_skill() -> Fallible {
    let definitions = Definitions::fold(&session_log().events);
    let candidates = definitions.candidates(&Policy::default());
    let candidate = candidates
        .iter()
        .find(|candidate| candidate.subject.name() == "scaled")
        .ok_or("scaled must be a candidate")?;

    let directory = TempDir::new("skills-candidate")?;
    let root = directory.path();

    // A proposal the catalog has never heard of.
    let empty = Catalog::load(&Layers::new().with_project(root))?;
    assert!(empty.show(candidate.subject.name()).is_none());

    // The draft a distillation would write first: a name and a description,
    // and nothing that validates. The catalog refuses it, which is the only
    // path there is: no function takes a candidate and returns a skill.
    let skill = root.join(candidate.subject.name());
    std::fs::create_dir_all(&skill)?;
    std::fs::write(
        skill.join(crate::replen_skills::manifest::MANIFEST),
        format!(
            "[skill]\nname = \"{}\"\ndescription = \"Multiply by the session's scale.\"\n",
            candidate.subject.name()
        ),
    )?;
    let refused = Catalog::load(&Layers::new().with_project(root))?;
    assert!(
        refused.show(candidate.subject.name()).is_none(),
        "a candidate must not become a skill without validating"
    );
    assert_eq!(refused.rejected().len(), 1);
    Ok(())
}
