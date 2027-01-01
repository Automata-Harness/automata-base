//! The analyst's own tests, over the defects this session actually produced.
//!
//! The regression corpus below is not a synthetic example: the three texts are
//! from this session's board, and they are the three classes the item names.
//! `K3.9b` records a guard named for a rule whose mutation left the suite green;
//! `H8.3` records `crates/replen-cli/tests/cost.rs` outside the widened scope; and
//! `H8.3` records `spend.rs` saying the cache column was not drawn while
//! `model_lines` already drew it. A classifier that cannot find those three is
//! not a classifier, and a ledger that finds a class with no evidence is not a
//! ledger.

use replen_base::replen_core::WORKSPACE_MARKER;
use std::cell::Cell;
use std::fs;
use std::path::{Path, PathBuf};

use replen_base::replen_evals::analyst::{
    Board, BoardFinding, DefectClass, GateLog, ItemDiff, Judge, LEDGER_SCHEMA, Ledger, Scope,
    Source, Sources, TraceEvent, analyse, analyse_with,
};
use replen_base::replen_testkit::TempDir;
use serde_json::json;

type Fallible = Result<(), Box<dyn std::error::Error>>;

/// A test implementation of the scope seam.
///
/// The production matcher is `replen_base::replen_plan::matches`, and the analyst deliberately
/// does not carry a second copy. Tests are outside the census's production
/// scan, so this fixture spells the board's language the way a caller would:
/// `*` and `?` within a component, `**` across components, and a bare name
/// covering the directory below it.
struct BoardScope;

impl Scope for BoardScope {
    fn outside(&self, scope: &[String], changed: &[String]) -> Vec<String> {
        changed
            .iter()
            .filter(|path| !scope.iter().any(|glob| glob_matches(glob, path)))
            .cloned()
            .collect()
    }
}

fn glob_matches(glob: &str, path: &str) -> bool {
    let pattern: Vec<&str> = glob.split('/').filter(|part| !part.is_empty()).collect();
    let segments: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
    match_segments(&pattern, &segments)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    match (pattern.split_first(), path.split_first()) {
        (None, None) => true,
        (Some((&"**", rest)), _) => {
            match_segments(rest, path) || (!path.is_empty() && match_segments(pattern, &path[1..]))
        }
        (Some((segment, rest)), Some((candidate, tail))) => {
            if *segment == "*" {
                match_segments(rest, tail)
            } else if segment.contains('*') || segment.contains('?') {
                wildcard(segment, candidate) && match_segments(rest, tail)
            } else {
                segment == candidate && match_segments(rest, tail)
            }
        }
        (None, Some(_)) | (_, None) => false,
    }
}

fn wildcard(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    wildcard_at(&pattern, &text)
}

fn wildcard_at(pattern: &[char], text: &[char]) -> bool {
    match pattern.split_first() {
        None => text.is_empty(),
        Some(('*', rest)) => {
            wildcard_at(rest, text) || (!text.is_empty() && wildcard_at(pattern, &text[1..]))
        }
        Some(('?', rest)) => !text.is_empty() && wildcard_at(rest, &text[1..]),
        Some((character, rest)) => text.first() == Some(character) && wildcard_at(rest, &text[1..]),
    }
}

fn board_fixture() -> Vec<BoardFinding> {
    vec![
        BoardFinding {
            item: String::from("K3.9b"),
            path: format!("{WORKSPACE_MARKER}/todo/K3.9b.md"),
            line: 23,
            text: String::from(
                "BLOCKING 1: deleting refuse_to_lower_a_floor from regenerate leaves 7/7 green. \
                 The test named for the rule calls the helper directly and never exercises \
                 regenerate.",
            ),
        },
        BoardFinding {
            item: String::from("H8.3"),
            path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
            line: 18,
            text: String::from(
                "crates/replen-cli/tests/cost.rs was outside the widened scope, which was my \
                 omission when I widened it.",
            ),
        },
        BoardFinding {
            item: String::from("H8.3"),
            path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
            line: 21,
            text: String::from(
                "spend.rs says the cache column is not drawn when model_lines already draws \
                 cached, and the undrawn thing is the rate.",
            ),
        },
    ]
}

#[test]
fn analyst_finds_the_three_classes_this_session_actually_produced() -> Fallible {
    let root = PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-evals"))
        .join("tests/fixtures/analyst/session-history");
    let board = Board::read(&root, &root)?;
    let sources = Sources {
        board: board.findings(),
        diffs: vec![ItemDiff {
            item: String::from("H8.3"),
            scope: vec![String::from("crates/replen-telemetry/**")],
            changed: vec![
                String::from("crates/replen-telemetry/src/cost.rs"),
                String::from("crates/replen-cli/tests/cost.rs"),
            ],
            commit: Some(String::from("6a73b555b305ab7a8c81a05a6241735938aea6d1")),
        }],
        ..Sources::default()
    };
    let ledger = analyse(&sources, &BoardScope);
    assert!(
        ledger.count_of(DefectClass::ClaimWithoutTest) > 0,
        "{}",
        ledger.render_json()?
    );
    assert!(
        ledger.count_of(DefectClass::ScopeCannotHoldWork) > 0,
        "{}",
        ledger.render_json()?
    );
    assert!(
        ledger.count_of(DefectClass::DocContradictsCode) > 0,
        "{}",
        ledger.render_json()?
    );
    Ok(())
}

#[test]
fn analyst_distinct_findings_keep_distinct_evidence() -> Fallible {
    let sources = Sources {
        board: vec![
            BoardFinding {
                item: String::from("H8.3"),
                path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
                line: 18,
                text: String::from("spend.rs says the cache column is not drawn"),
            },
            BoardFinding {
                item: String::from("H8.3"),
                path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
                line: 21,
                text: String::from("the documentation says the parser accepts tabs"),
            },
        ],
        ..Sources::default()
    };
    let ledger = analyse(&sources, &BoardScope);
    let doc: Vec<_> = ledger
        .entries()
        .iter()
        .filter(|entry| entry.class == DefectClass::DocContradictsCode)
        .collect();
    assert_eq!(doc.len(), 2, "{doc:?}");
    let lines: Vec<_> = doc.iter().filter_map(|entry| entry.evidence.line).collect();
    assert_eq!(lines, vec![18, 21]);
    Ok(())
}

#[test]
fn analyst_findings_that_share_a_line_keep_their_own_text() -> Fallible {
    // Two versions of one item can hold different findings on the same line.
    // Keying on the line alone would merge them; the text is the other half.
    let sources = Sources {
        board: vec![
            BoardFinding {
                item: String::from("H8.3"),
                path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
                line: 9,
                text: String::from("spend.rs says the cache column is not drawn"),
            },
            BoardFinding {
                item: String::from("H8.3"),
                path: format!("{WORKSPACE_MARKER}/todo/H8.3.md"),
                line: 9,
                text: String::from("the doc says the parser accepts tabs"),
            },
        ],
        ..Sources::default()
    };
    let ledger = analyse(&sources, &BoardScope);
    let doc: Vec<_> = ledger
        .entries()
        .iter()
        .filter(|entry| entry.class == DefectClass::DocContradictsCode)
        .collect();
    assert_eq!(doc.len(), 2, "{doc:?}");
    Ok(())
}

#[test]
fn analyst_a_non_empty_ledger_survives_render_then_parse() -> Fallible {
    let ledger = analyse(
        &Sources {
            board: board_fixture(),
            ..Sources::default()
        },
        &BoardScope,
    );
    assert!(!ledger.is_empty());
    let parsed = Ledger::parse(&ledger.render_json()?)?;
    assert_eq!(ledger, parsed);
    Ok(())
}

#[test]
fn analyst_parse_refuses_an_unknown_schema_or_class() -> Fallible {
    let ledger = analyse(
        &Sources {
            board: board_fixture(),
            ..Sources::default()
        },
        &BoardScope,
    );
    let mut value = ledger.to_json();
    value["schema"] = json!("replen.improve/2");
    assert!(Ledger::parse(&value.to_string()).is_err());

    let mut value = ledger.to_json();
    value["schema"] = json!(LEDGER_SCHEMA);
    value["entries"][0]["class"] = json!("not-a-class");
    assert!(Ledger::parse(&value.to_string()).is_err());

    let mut value = ledger.to_json();
    value["entries"][0]["source"] = json!("not-a-source");
    assert!(Ledger::parse(&value.to_string()).is_err());
    Ok(())
}

#[test]
fn analyst_drops_a_finding_without_evidence() -> Fallible {
    let sources = Sources {
        board: vec![BoardFinding {
            item: String::from("K3.9b"),
            path: String::new(),
            line: 1,
            text: String::from("the test is untested"),
        }],
        events: vec![TraceEvent {
            session: String::from("sess_a"),
            seq: 1,
            at: 1,
            tool: String::from("repl"),
            arguments: String::from("{}"),
            ok: false,
            code: Some(String::from("tool.failed")),
            path: String::new(),
        }],
        gates: vec![GateLog {
            path: String::new(),
            step: String::from("test"),
            exit: 1,
            text: String::from("failed"),
        }],
        diffs: vec![ItemDiff {
            item: String::from("A"),
            scope: vec![String::from("src/**")],
            changed: vec![String::new()],
            commit: None,
        }],
    };
    let ledger = analyse(&sources, &BoardScope);
    assert!(
        ledger.is_empty(),
        "an unsourced entry survived: {}",
        ledger.render_json()?
    );
    Ok(())
}

#[test]
fn analyst_a_source_that_was_not_read_produces_no_entries() -> Fallible {
    let ledger = analyse(&Sources::default(), &BoardScope);
    assert!(ledger.is_empty());
    assert_eq!(ledger.len(), 0);
    assert_eq!(
        ledger.render_json()?,
        "{\n  \"entries\": [],\n  \"schema\": \"replen.improve/1\"\n}\n"
    );
    Ok(())
}

#[test]
fn analyst_every_entry_names_one_source_and_its_evidence() -> Fallible {
    let sources = Sources {
        board: board_fixture(),
        diffs: vec![ItemDiff {
            item: String::from("A"),
            scope: vec![String::from("src/**")],
            changed: vec![String::from("docs/readme.md")],
            commit: None,
        }],
        events: vec![
            TraceEvent {
                session: String::from("sess_a"),
                seq: 1,
                at: 10,
                tool: String::from("repl"),
                arguments: String::from("{}"),
                ok: true,
                code: None,
                path: format!("{WORKSPACE_MARKER}/sessions/sess_a/events.sqlite"),
            },
            TraceEvent {
                session: String::from("sess_a"),
                seq: 2,
                at: 20,
                tool: String::from("repl"),
                arguments: String::from("{}"),
                ok: true,
                code: None,
                path: format!("{WORKSPACE_MARKER}/sessions/sess_a/events.sqlite"),
            },
        ],
        gates: vec![GateLog {
            path: String::from("target/gates/check.log"),
            step: String::from("check"),
            exit: 1,
            text: String::from("error: a check failed"),
        }],
    };
    let ledger = analyse(&sources, &BoardScope);
    assert!(!ledger.is_empty());
    let mut sources_seen = Vec::new();
    for entry in ledger.entries() {
        assert_ne!(entry.evidence.path.trim(), "");
        assert_ne!(entry.evidence.id.trim(), "");
        assert!(
            entry.class == DefectClass::ClaimWithoutTest
                || entry.class == DefectClass::ScopeCannotHoldWork
                || entry.class == DefectClass::DocContradictsCode
                || entry.class == DefectClass::BoardTreeDrift
                || entry.class == DefectClass::RepeatedToolCall
                || entry.class == DefectClass::ErrorInCommand
                || entry.class == DefectClass::ReviewerMissed
        );
        if !sources_seen.contains(&entry.source) {
            sources_seen.push(entry.source);
        }
    }
    assert!(sources_seen.contains(&Source::BoardFindings));
    assert!(sources_seen.contains(&Source::Diff));
    assert!(sources_seen.contains(&Source::EventLog));
    assert!(sources_seen.contains(&Source::GateLog));
    let value = ledger.to_json();
    let entries = value["entries"]
        .as_array()
        .ok_or("the ledger has no entries array")?;
    let first = entries.first().ok_or("the ledger rendered no entries")?;
    for key in [
        "id",
        "class",
        "source",
        "evidence",
        "count",
        "cost",
        "first_seen",
        "last_seen",
    ] {
        assert!(
            first.get(key).is_some(),
            "the entry has no `{key}`: {first}"
        );
    }
    assert!(first["evidence"].get("path").is_some());
    assert!(first["evidence"].get("line").is_some());
    assert!(first["evidence"].get("id").is_some());
    Ok(())
}

#[test]
fn analyst_is_deterministic() -> Fallible {
    let sources = Sources {
        board: board_fixture(),
        diffs: vec![ItemDiff {
            item: String::from("H8.3"),
            scope: vec![String::from("crates/replen-telemetry/**")],
            changed: vec![String::from("crates/replen-cli/tests/cost.rs")],
            commit: None,
        }],
        ..Sources::default()
    };
    let first = analyse(&sources, &BoardScope).render_json()?;
    let second = analyse(&sources, &BoardScope).render_json()?;
    assert_eq!(first, second);
    assert_ne!(first, "");
    Ok(())
}

#[test]
fn analyst_counts_the_extra_calls_of_a_repeated_call() -> Fallible {
    let call = |seq: u64, at: u64| TraceEvent {
        session: String::from("sess_a"),
        seq,
        at,
        tool: String::from("repl"),
        arguments: String::from("{\"code\":\"2 + 2\"}"),
        ok: true,
        code: None,
        path: format!("{WORKSPACE_MARKER}/sessions/sess_a/events.sqlite"),
    };
    let sources = Sources {
        events: vec![call(1, 10), call(2, 20), call(3, 30)],
        ..Sources::default()
    };
    let ledger = analyse(&sources, &BoardScope);
    let entry = ledger
        .entries()
        .iter()
        .find(|entry| entry.class == DefectClass::RepeatedToolCall)
        .ok_or("the repeated call was not counted")?;
    assert_eq!(entry.count, 2, "three calls are two repeats");
    assert_eq!(entry.cost, 2);
    assert_eq!(entry.first_seen, 10);
    assert_eq!(entry.last_seen, 30);
    Ok(())
}

#[test]
fn analyst_counts_a_gate_step_that_failed_twice() -> Fallible {
    let log = |index: u64| GateLog {
        path: format!("target/gates/check-{index}.log"),
        step: String::from("check"),
        exit: 1,
        text: String::from("error: the check failed"),
    };
    let sources = Sources {
        gates: vec![log(1), log(2)],
        ..Sources::default()
    };
    let ledger = analyse(&sources, &BoardScope);
    let entry = ledger
        .entries()
        .iter()
        .find(|entry| entry.class == DefectClass::ErrorInCommand)
        .ok_or("the failed gate step was not counted")?;
    assert_eq!(entry.count, 2);
    assert_eq!(entry.cost, 2);
    assert_eq!(entry.source, Source::GateLog);
    Ok(())
}

#[test]
fn analyst_names_a_diff_outside_the_item_scope() -> Fallible {
    let ledger = analyse(
        &Sources {
            diffs: vec![ItemDiff {
                item: String::from("A6.16"),
                scope: vec![String::from("crates/replen-evals/**")],
                changed: vec![
                    String::from("crates/replen-evals/src/analyst.rs"),
                    String::from("crates/replen-cli/src/improve.rs"),
                ],
                commit: None,
            }],
            ..Sources::default()
        },
        &BoardScope,
    );
    let entry = ledger
        .entries()
        .iter()
        .find(|entry| entry.class == DefectClass::ScopeCannotHoldWork)
        .ok_or("the out-of-scope path was not named")?;
    assert_eq!(entry.evidence.path, "crates/replen-cli/src/improve.rs");
    assert_eq!(entry.count, 1);
    assert_eq!(entry.source, Source::Diff);
    Ok(())
}

#[test]
fn analyst_a_judge_is_consulted_only_where_no_rule_fires() -> Fallible {
    struct CountingJudge {
        calls: Cell<usize>,
    }
    impl Judge for CountingJudge {
        fn classify(&self, _text: &str) -> Option<DefectClass> {
            self.calls.set(self.calls.get() + 1);
            Some(DefectClass::ReviewerMissed)
        }
    }
    let judge = CountingJudge {
        calls: Cell::new(0),
    };
    let sources = Sources {
        board: vec![
            BoardFinding {
                item: String::from("K3.9b"),
                path: format!("{WORKSPACE_MARKER}/todo/K3.9b.md"),
                line: 23,
                text: String::from("the guard is untested and the mutation leaves the suite green"),
            },
            BoardFinding {
                item: String::from("X1"),
                path: format!("{WORKSPACE_MARKER}/todo/X1.md"),
                line: 4,
                text: String::from("a fact no rule knows how to read"),
            },
        ],
        ..Sources::default()
    };
    let ledger = analyse_with(&sources, &judge, &BoardScope);
    assert_eq!(
        judge.calls.get(),
        1,
        "the judge was consulted for a rule match"
    );
    assert_eq!(ledger.count_of(DefectClass::ClaimWithoutTest), 1);
    assert_eq!(ledger.count_of(DefectClass::ReviewerMissed), 1);
    assert_eq!(ledger.len(), 2);
    Ok(())
}

#[test]
fn analyst_leaves_an_unclassified_finding_out_rather_than_inventing_one() -> Fallible {
    let ledger = analyse(
        &Sources {
            board: vec![BoardFinding {
                item: String::from("X1"),
                path: format!("{WORKSPACE_MARKER}/todo/X1.md"),
                line: 4,
                text: String::from("a fact no rule knows how to read"),
            }],
            ..Sources::default()
        },
        &BoardScope,
    );
    assert!(ledger.is_empty());
    Ok(())
}

#[test]
fn analyst_reads_the_board_findings_and_scope_from_front_matter() -> Fallible {
    let root = TempDir::new("analyst-board")?;
    let todo = root.path().join(WORKSPACE_MARKER).join("todo");
    fs::create_dir_all(&todo)?;
    fs::write(
        todo.join("K3.9b.md"),
        "---\nid: K3.9b\nscope: [\"crates/replen-knowledge/tests/golden.rs\"]\nfindings:\n  - \"BLOCKING 1: the guard is untested; mutating it leaves 7/7 green.\"\n  - BLOCKING 2: the test only asserts the helper returns empty.\n---\n\n# K3.9b\n",
    )?;
    fs::write(
        todo.join("H8.3.md"),
        "---\nid: H8.3\nscope: [\"crates/replen-telemetry/**\"]\nfindings:\n  - \"crates/replen-cli/tests/cost.rs was outside the widened scope.\"\n---\n\n# H8.3\n",
    )?;
    let board = Board::read(root.path(), &todo)?;
    assert_eq!(board.items().len(), 2);
    let findings = board.findings();
    assert_eq!(findings.len(), 3);
    let k3 = board
        .items()
        .iter()
        .find(|item| item.id == "K3.9b")
        .ok_or("K3.9b was not read")?;
    assert_eq!(
        k3.scope,
        vec![String::from("crates/replen-knowledge/tests/golden.rs")]
    );
    assert_eq!(k3.findings.len(), 2);
    assert!(k3.findings[0].text.starts_with("BLOCKING 1"));
    assert!(k3.findings[1].text.contains("only asserts"));
    let h8 = board
        .items()
        .iter()
        .find(|item| item.id == "H8.3")
        .ok_or("H8.3 was not read")?;
    assert_eq!(h8.scope, vec![String::from("crates/replen-telemetry/**")]);
    Ok(())
}

#[test]
fn analyst_scope_seam_uses_the_board_glob_language() {
    fn covered(glob: &str, path: &str) -> bool {
        BoardScope
            .outside(&[glob.to_owned()], &[path.to_owned()])
            .is_empty()
    }
    assert!(covered("crates/a/**", "crates/a/src/lib.rs"));
    assert!(covered("crates/a/**", "crates/a"));
    assert!(!covered("crates/a/**", "crates/b/src/lib.rs"));
    assert!(covered("src/*.rs", "src/lib.rs"));
    assert!(!covered("src/*.rs", "src/a/lib.rs"));
    assert!(covered("src/**/test_*.rs", "src/a/b/test_x.rs"));
}

#[test]
fn analyst_ledger_write_is_a_file_a_reader_can_open() -> Fallible {
    let root = TempDir::new("analyst-ledger")?;
    let path = root
        .path()
        .join(WORKSPACE_MARKER)
        .join("improve/ledger.json");
    let ledger = Ledger::new(Vec::new());
    ledger.write(&path)?;
    let text = fs::read_to_string(&path)?;
    assert_eq!(text, ledger.render_json()?);
    assert!(Path::new(&path).is_file());
    Ok(())
}
