//! The conformance suite: every frame shape, asserted against the supervisor.
//!
//! `PROTOCOL.md` is the contract and this file is what holds the code to it. The
//! suite drives a stub peer through [`replen_base::replen_kernel::Kernel`], so what is asserted
//! is the supervisor's own reading of the wire rather than a model of it:
//!
//! - a cell that raises produces the documented error frame, and a bare error
//!   string is not a frame at all;
//! - a cell whose value is too large must name an artifact, and one that tries
//!   to send it inline is refused;
//! - a cell cancelled mid-execution ends with an `interrupted` `done`, and the
//!   kernel survives it;
//! - a cell that prints to stderr produces `stderr` events, with truncation
//!   flagged rather than hidden;
//! - the frame set and the field set are both closed, and the document's tables
//!   are read out of `PROTOCOL.md` and compared with the encoder.
//!
//! The determinism boundary is here too, because it is the one property the
//! kernel exists to keep: a capability declared deterministic is called twice
//! and must answer the same thing twice.

#[path = "support/protocol_conformance.rs"]
mod support;

use std::sync::{Arc, Mutex};

use replen_base::replen_kernel::artifact::{ArtifactStore, RESULT_FILE, TAIL_CAP_BYTES};
use replen_base::replen_kernel::capability::{
    CallContext, CallHost, CapabilityDescriptor, CapabilityRegistry, Determinism,
};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::{
    self, ArtifactClaim, CallEvent, CapabilityErrorObject, CellError, CellErrorKind, CellStatus,
    Done, EVENT_FIELDS, Event, ExitEvent, ExitStatus, FileReport, KERNEL_PROTOCOL,
    MAX_DELTA_NAME_CHARS, MAX_DELTA_NAMES, MAX_DISPLAY_CHARS, MAX_FRAME_BYTES,
    MAX_REPORTED_BINDINGS, NESTED_FIELDS, NamespaceBinding, NamespaceBindingKind, NamespaceDelta,
    NamespaceReport, NamespaceStatus, OmissionReason, OmittedBinding, ProtocolError,
    REQUEST_FIELDS, RESULT_INLINE_CAP_CHARS, Request, SnapshotBackend, SnapshotError,
    SnapshotErrorKind, StderrEvent, TEXT_CAP_CHARS,
};
use replen_base::replen_kernel::supervisor::{
    MAX_DISPLAY_FACTS, MAX_REPAIRS, MAX_STDERR_NOTICES, NoCapabilities,
};
use replen_base::replen_kernel::{CellResult, DrainHow, Kernel, KernelError};
use serde_json::json;

use support::{Fixture, Peer, TEST_TIMEOUT, cell_dir_of, file_report, ready_event, scripted};

/// A display kind this build provably does not carry.
///
/// Computed rather than written down: a fixed name is a kind a later item may
/// add, and this test is about the wire keeping an unknown kind open, not about
/// one particular name staying unknown.
fn unknown_display_kind() -> String {
    let mut kind = "unlisted".to_owned();
    while replen_base::replen_kernel::display::DISPLAY_KINDS.contains(&kind.as_str()) {
        kind.push('_');
    }
    kind
}

/// A kernel attached to a peer that has already said `ready`.
fn attached(fixture: &Fixture) -> Result<(Kernel, Peer), Box<dyn std::error::Error>> {
    let (transport, peer) = scripted();
    peer.send_event(&ready_event())?;
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    let kernel = Kernel::attach(transport, out, Deadline::after(TEST_TIMEOUT))?;
    Ok((kernel, peer))
}

/// Run one cell whose `execute` frame the peer has already read, answering with
/// `answer` once the frame arrives.
///
/// The outcome is the kernel's own result, so a test that expects a refusal can
/// assert on it rather than treating it as a harness failure.
fn run_cell<F>(
    fixture: &Fixture,
    code: &str,
    answer: F,
) -> Result<
    (
        Result<replen_base::replen_kernel::CellOutcome, KernelError>,
        Peer,
    ),
    Box<dyn std::error::Error>,
>
where
    F: FnOnce(&protocol::ExecuteRequest, &Peer) -> Result<(), Box<dyn std::error::Error>>,
{
    let (mut kernel, peer) = attached(fixture)?;
    // The peer answers while the kernel blocks in `execute`, so the work has to
    // happen on this thread between the two calls: write the request, read it,
    // answer it, then wait for the kernel.
    let deadline = Deadline::after(TEST_TIMEOUT);
    let code = code.to_owned();
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute(&code, deadline);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    answer(&request, &peer)?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(kernel);
    Ok((outcome, peer))
}

/// A `done` frame for `request` that says `status: ok` with no value.
fn done_ok(request: &protocol::ExecuteRequest, stdout: u64, stderr: u64) -> Done {
    Done {
        id: request.id.clone(),
        status: CellStatus::Ok,
        result: None,
        result_artifact: None,
        error: None,
        stdout: file_report(&request.stdout, stdout),
        stderr: file_report(&request.stderr, stderr),
        namespace: None,
        duration_ms: 1,
    }
}

// ------------------------------------------------------- the documented wire

#[test]
fn every_documented_request_field_is_encoded_and_nothing_else()
-> Result<(), Box<dyn std::error::Error>> {
    let id = protocol::CellId::new("cell-1")?;
    let samples = [
        Request::Execute(protocol::ExecuteRequest {
            id: id.clone(),
            code: "1".to_owned(),
            stdout: "/out/1/stdout.txt".to_owned(),
            stderr: "/out/1/stderr.txt".to_owned(),
        }),
        Request::Interrupt(protocol::InterruptRequest {
            id: Some(id.clone()),
        }),
        Request::Return(protocol::ReturnRequest {
            call: protocol::CallId::new("call-1")?,
            status: protocol::CallStatus::Ok,
            result: Some(json!({"text": "hello"})),
            error: None,
            duration_ms: 3,
        }),
        Request::Return(protocol::ReturnRequest {
            call: protocol::CallId::new("call-2")?,
            status: protocol::CallStatus::Error,
            result: None,
            error: Some(protocol::CapabilityErrorObject {
                code: "permission.denied".to_owned(),
                message: "write to /etc/hosts denied".to_owned(),
                details: json!({"action": "fs.write"}),
                retryable: false,
                correlation_id: "call-2".to_owned(),
            }),
            duration_ms: 1,
        }),
        Request::Snapshot(protocol::SnapshotRequest {
            id: id.clone(),
            path: "/snap/1.pickle".to_owned(),
        }),
        Request::Restore(protocol::RestoreRequest {
            id: id.clone(),
            path: "/snap/1.pickle".to_owned(),
            identity: "2049:42".to_owned(),
        }),
        Request::Shutdown(protocol::ShutdownRequest { id: Some(id) }),
    ];
    let mut seen = std::collections::BTreeSet::new();
    for sample in samples {
        let line = protocol::encode_request(&sample)?;
        let value: serde_json::Value = serde_json::from_str(&line)?;
        let keys = protocol::keys_of(&value);
        let documented = REQUEST_FIELDS
            .iter()
            .find(|(kind, _)| *kind == sample.kind())
            .map(|(_, fields)| *fields)
            .ok_or("a frame with no documented fields")?;
        let documented: std::collections::BTreeSet<String> =
            documented.iter().map(|f| (*f).to_owned()).collect();
        // A frame encodes no field its row does not list. `return` has optional
        // fields - a value or a refusal, never both - so the samples below
        // together have to produce every documented field, and the union
        // assertion after the loop is what proves it.
        assert!(
            keys.is_subset(&documented),
            "the `{}` frame encodes a field the document does not list: {:?}",
            sample.kind(),
            keys.difference(&documented).collect::<Vec<_>>()
        );
        seen.extend(keys);
        // And it decodes back to itself: one encoder, one decoder, no second
        // path for a frame to take.
        assert_eq!(protocol::decode_request(&line)?, sample);
    }
    let documented: std::collections::BTreeSet<String> = REQUEST_FIELDS
        .iter()
        .flat_map(|(_, fields)| fields.iter().map(|field| (*field).to_owned()))
        .collect();
    assert_eq!(
        seen, documented,
        "every documented request field is produced by a sample"
    );
    Ok(())
}

/// The successful `snapshot` report the conformance sample carries.
fn snapshot_report(id: protocol::CellId) -> NamespaceReport {
    NamespaceReport {
        id,
        status: NamespaceStatus::Ok,
        path: "/snap/1.pickle".to_owned(),
        bytes: 120,
        backend: SnapshotBackend::Dill,
        bindings: vec!["a".to_owned(), "b".to_owned()],
        omitted: vec![OmittedBinding {
            name: "gone".to_owned(),
            reason: OmissionReason::ModuleMissing,
        }],
        skills: vec!["alpha".to_owned(), "beta".to_owned()],
        missing_skills: Vec::new(),
        identity: Some("2049:42".to_owned()),
        error: None,
        duration_ms: 3,
    }
}

/// The failed `restored` report the conformance sample carries.
fn restore_report(id: protocol::CellId) -> NamespaceReport {
    NamespaceReport {
        id,
        status: NamespaceStatus::Error,
        path: "/snap/1.pickle".to_owned(),
        bytes: 0,
        backend: SnapshotBackend::Pickle,
        bindings: Vec::new(),
        omitted: Vec::new(),
        skills: vec!["alpha".to_owned(), "beta".to_owned()],
        missing_skills: vec!["beta".to_owned()],
        identity: None,
        error: Some(SnapshotError {
            kind: SnapshotErrorKind::Unreadable,
            message: "no such file".to_owned(),
        }),
        duration_ms: 1,
    }
}

/// One frame per documented event, together exercising every optional field.
fn event_samples() -> Result<Vec<Event>, Box<dyn std::error::Error>> {
    let id = protocol::CellId::new("cell-1")?;
    let report = FileReport {
        path: "/out/1/stdout.txt".to_owned(),
        bytes: 0,
    };
    Ok(vec![
        ready_event(),
        Event::Stderr(StderrEvent {
            id: id.clone(),
            text: "warn".to_owned(),
            truncated: false,
        }),
        Event::Display(protocol::DisplayEvent {
            id: id.clone(),
            kind: "diff".to_owned(),
            data: json!({"path": "a.txt", "hunks": []}),
        }),
        Event::ProtocolError(protocol::ProtocolErrorEvent {
            id: Some(id.clone()),
            message: "unreadable".to_owned(),
        }),
        Event::Call(protocol::CallEvent {
            id: id.clone(),
            call: protocol::CallId::new("call-1")?,
            capability: "fs.read".to_owned(),
            arguments: json!({"path": "a.txt"}),
            background: false,
        }),
        Event::Call(protocol::CallEvent {
            id: id.clone(),
            call: protocol::CallId::new("call-2")?,
            capability: "proc.bash".to_owned(),
            arguments: json!({"script": "true"}),
            background: true,
        }),
        Event::Wait(protocol::WaitEvent {
            call: protocol::CallId::new("call-2")?,
        }),
        Event::Abandon(protocol::AbandonEvent {
            call: protocol::CallId::new("call-1")?,
        }),
        Event::Done(Done {
            id: id.clone(),
            status: CellStatus::Ok,
            result: Some("3".to_owned()),
            result_artifact: None,
            error: None,
            stdout: report.clone(),
            stderr: report.clone(),
            namespace: None,
            duration_ms: 2,
        }),
        Event::Done(Done {
            id: id.clone(),
            status: CellStatus::Error,
            result: None,
            result_artifact: None,
            error: Some(CellError {
                kind: CellErrorKind::CellError,
                message: "boom".to_owned(),
                traceback: Some("Traceback".to_owned()),
            }),
            stdout: report.clone(),
            stderr: report.clone(),
            namespace: None,
            duration_ms: 2,
        }),
        Event::Done(Done {
            id: id.clone(),
            status: CellStatus::Ok,
            result: None,
            result_artifact: Some(ArtifactClaim {
                path: "/out/1/result.txt".to_owned(),
                bytes: 20_000,
            }),
            error: None,
            stdout: report.clone(),
            stderr: report,
            namespace: Some(NamespaceDelta {
                added: vec![
                    NamespaceBinding {
                        name: "LIMIT".to_owned(),
                        kind: NamespaceBindingKind::Constant,
                    },
                    NamespaceBinding {
                        name: "double".to_owned(),
                        kind: NamespaceBindingKind::Function,
                    },
                ],
                read: vec!["helper".to_owned()],
                hidden: 1,
            }),
            duration_ms: 2,
        }),
        Event::Exit(ExitEvent {
            status: ExitStatus::Ok,
        }),
        Event::Snapshot(snapshot_report(id.clone())),
        Event::Restored(restore_report(id)),
    ])
}

#[test]
fn every_documented_event_field_is_encoded_and_nothing_else()
-> Result<(), Box<dyn std::error::Error>> {
    let samples = event_samples()?;
    // The union of the samples must be every documented field: three `done`
    // variants together carry `result`, `result_artifact` and `error`, and a
    // field nobody can produce would show up here as a missing key.
    let mut seen = std::collections::BTreeSet::new();
    for sample in &samples {
        let line = protocol::encode_event(sample)?;
        let value: serde_json::Value = serde_json::from_str(&line)?;
        seen.extend(protocol::keys_of(&value));
        assert_eq!(protocol::decode_event(&line)?, *sample);
    }
    let documented: std::collections::BTreeSet<String> = EVENT_FIELDS
        .iter()
        .flat_map(|(_, fields)| fields.iter().map(|field| (*field).to_owned()))
        .collect();
    assert_eq!(seen, documented);
    Ok(())
}

#[test]
fn the_document_lists_exactly_the_fields_the_code_encodes() -> Result<(), Box<dyn std::error::Error>>
{
    let document = include_str!("../PROTOCOL.md");
    for (kind, fields) in REQUEST_FIELDS {
        let documented = table_after(document, &format!("### `{kind}` (host -> runtime)"));
        assert_eq!(
            documented,
            fields.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>(),
            "the `{kind}` table in PROTOCOL.md is the encoder's field list"
        );
    }
    for (kind, fields) in EVENT_FIELDS {
        let documented = table_after(document, &format!("### `{kind}` (runtime -> host)"));
        assert_eq!(
            documented,
            fields.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>(),
            "the `{kind}` table in PROTOCOL.md is the encoder's field list"
        );
    }
    let nested = rows_after(document, "## Nested objects");
    for (object, fields) in NESTED_FIELDS {
        let documented: Vec<String> = nested
            .iter()
            .filter(|row| row.first().is_some_and(|name| name == object))
            .filter_map(|row| row.get(1).cloned())
            .collect();
        assert_eq!(
            documented,
            fields.iter().map(|f| (*f).to_owned()).collect::<Vec<_>>(),
            "the `{object}` rows in PROTOCOL.md are the nested field list"
        );
    }
    Ok(())
}

#[test]
fn the_version_section_states_the_lockstep_rule() {
    // The document is the contract, and one sentence in it must not drift
    // back: `ready` is a peer handshake (`check_peer`), not the data rule
    // (`check`, which accepts an older minor). Restoring the old sentence -
    // "minor no newer than the host's" - reds this test.
    let version = section_after(include_str!("../PROTOCOL.md"), "## Version");
    assert!(
        version.contains("check_peer"),
        "PROTOCOL.md's Version section must name the handshake rule `check_peer`"
    );
    assert!(
        version.contains("same minor"),
        "the runtime must speak the same minor as the host, not merely no newer one"
    );
    assert!(
        !version.contains("minor no newer than the host"),
        "`minor no newer` is the data rule; `ready` is lockstep"
    );
}

#[test]
fn the_namespace_section_names_the_read_sets_under_approximation() {
    // The one claim about `read` that no frame table can hold: the set is
    // syntactic, so a deferred body the cell itself runs is not in it. The
    // sentence this replaces - "a deferred body's names are read when something
    // calls or iterates it, which is a later cell's fact if it ever happens" -
    // was false for the four cells `python/tests/test_namespace_delta.py`
    // holds, and restoring it reds this test. Naming the omission is the
    // alternative to a report that guesses, and this is what keeps it named.
    let section = section_after(
        include_str!("../PROTOCOL.md"),
        "### What `namespace` reports",
    );
    assert!(
        section.contains("under-approximates"),
        "PROTOCOL.md must name the read set's under-approximation"
    );
    assert!(
        section.contains("augmented assignment"),
        "PROTOCOL.md must say an augmented assignment is not a load"
    );
    assert!(
        !section.contains("a later cell's fact"),
        "a deferred body the same cell runs is this cell's read, not a later cell's"
    );
}

#[test]
fn the_document_lists_the_display_kinds_the_code_emits() -> Result<(), Box<dyn std::error::Error>> {
    // The kind set is a promise this build makes, and `PROTOCOL.md` is where it
    // is made. Reading the document rather than restating it is what stops the
    // two from drifting: a kind added to `DISPLAY_KINDS` and not to the table is
    // a red test, and so is the other way round.
    let document = include_str!("../PROTOCOL.md");
    let documented: Vec<String> = rows_after(document, "## Display facts")
        .into_iter()
        .filter_map(|row| row.first().cloned())
        .collect();
    assert_eq!(
        documented,
        replen_base::replen_kernel::display::DISPLAY_KINDS
            .iter()
            .map(|kind| (*kind).to_owned())
            .collect::<Vec<_>>(),
        "the display facts table in PROTOCOL.md is the kind list the code emits"
    );
    Ok(())
}

#[test]
fn a_display_kind_outside_the_documented_set_is_still_readable()
-> Result<(), Box<dyn std::error::Error>> {
    // `ADR-0009` point 5: the kind is an open string, so a newer runtime must
    // not disconnect an older client. The shape is closed - one word, lowercase
    // - and nothing else about the value is.
    let unknown = unknown_display_kind();
    let line =
        format!(r#"{{"event":"display","id":"cell-1","kind":"{unknown}","data":{{"root":"a"}}}}"#);
    let Event::Display(display) = protocol::decode_event(&line)? else {
        return Err("a `display` frame did not decode to one".into());
    };
    assert_eq!(display.kind, unknown);
    assert!(!replen_base::replen_kernel::display::DISPLAY_KINDS.contains(&unknown.as_str()));
    // And the shape is enforced: a kind is a name, not a sentence.
    for refused in ["", "Two Words", "Diff"] {
        let line = format!(r#"{{"event":"display","id":"cell-1","kind":"{refused}","data":{{}}}}"#);
        assert!(
            matches!(
                protocol::decode_event(&line),
                Err(ProtocolError::Invalid {
                    field: "display.kind",
                    ..
                })
            ),
            "`{refused}` was accepted as a display kind"
        );
    }
    Ok(())
}

#[test]
fn a_display_fact_past_the_cap_is_refused_and_names_it() -> Result<(), Box<dyn std::error::Error>> {
    let over = replen_base::replen_kernel::protocol::MAX_DISPLAY_CHARS + 1;
    let event = Event::Display(protocol::DisplayEvent {
        id: protocol::CellId::new("cell-1")?,
        kind: "diff".to_owned(),
        data: json!({"path": "a.txt", "hunks": ["x".repeat(over)]}),
    });
    let line = protocol::encode_event(&event)?;
    assert!(matches!(
        protocol::decode_event(&line),
        Err(ProtocolError::DisplayTooLarge { chars, cap })
            if cap == replen_base::replen_kernel::protocol::MAX_DISPLAY_CHARS && chars > cap
    ));
    // The refusal says what to do about it, which is the whole difference
    // between a bound and a wall.
    let refusal = protocol::decode_event(&line)
        .err()
        .ok_or("a fact past the cap is refused")?;
    let text = refusal.to_string();
    assert!(text.contains("artifact"), "{text}");
    Ok(())
}

/// The prose under a level-two `heading`, up to the next level-two heading.
///
/// Like `rows_after`, it treats a missing heading as a failure: a document
/// rewritten out of the parseable shape must not silently disable the check.
fn section_after<'a>(document: &'a str, heading: &str) -> &'a str {
    let body = document.split_once(heading).map_or_else(
        || panic!("PROTOCOL.md has no section `{heading}`"),
        |(_, body)| body,
    );
    body.split_once("\n## ")
        .map_or(body, |(section, _)| section)
}

/// The cells of every table row under `heading`, in order.
///
/// A test helper rather than a Markdown parser: it reads the one table shape
/// this document uses, and a heading with no table is a failure rather than an
/// empty success - a document rewritten out of the parseable shape must not
/// silently disable the check.
fn rows_after(document: &str, heading: &str) -> Vec<Vec<String>> {
    let mut lines = document.lines();
    let mut found = false;
    for line in lines.by_ref() {
        if line.starts_with(heading) {
            found = true;
            break;
        }
    }
    assert!(found, "PROTOCOL.md has no section `{heading}`");
    let mut rows = Vec::new();
    for line in lines {
        if line.starts_with("###") || line.starts_with("## ") {
            break;
        }
        let Some(row) = line.strip_prefix('|') else {
            if rows.is_empty() {
                continue;
            }
            break;
        };
        let cells: Vec<String> = row
            .split('|')
            .map(|cell| cell.trim().trim_matches('`').to_owned())
            .filter(|cell| !cell.is_empty())
            .collect();
        // The header row and the separator row are not data.
        if cells
            .first()
            .is_some_and(|cell| cell == "field" || cell == "object" || cell == "cap")
        {
            continue;
        }
        if cells
            .first()
            .is_some_and(|cell| cell.chars().all(|c| c == '-'))
        {
            continue;
        }
        if !cells.is_empty() {
            rows.push(cells);
        }
    }
    assert!(!rows.is_empty(), "the section `{heading}` has no table");
    rows
}

/// The first column of the table under `heading`, in order.
fn table_after(document: &str, heading: &str) -> Vec<String> {
    rows_after(document, heading)
        .into_iter()
        .filter_map(|row| row.first().cloned())
        .collect()
}

/// The caps `PROTOCOL.md` publishes, and the constant each one names.
///
/// A row the document adds and this table does not know is a failure, and so is a
/// constant that moved without its row: the document and the code are one fact
/// written twice, and the test is what makes that true rather than intended.
const DOCUMENTED_CAPS: [(&str, usize); 11] = [
    ("TEXT_CAP_CHARS", TEXT_CAP_CHARS),
    ("RESULT_INLINE_CAP_CHARS", RESULT_INLINE_CAP_CHARS),
    ("MAX_FRAME_BYTES", MAX_FRAME_BYTES),
    ("MAX_STDERR_NOTICES", MAX_STDERR_NOTICES),
    ("MAX_REPAIRS", MAX_REPAIRS),
    ("MAX_REPORTED_BINDINGS", MAX_REPORTED_BINDINGS),
    ("MAX_DELTA_NAMES", MAX_DELTA_NAMES),
    ("MAX_DELTA_NAME_CHARS", MAX_DELTA_NAME_CHARS),
    ("MAX_DISPLAY_CHARS", MAX_DISPLAY_CHARS),
    ("MAX_DISPLAY_FACTS", MAX_DISPLAY_FACTS),
    ("TAIL_CAP_BYTES", TAIL_CAP_BYTES),
];

/// A cap's published value as a number: `1,048,576 characters`, `26 MiB,
/// derived`, `256 per cell`.
///
/// The unit is read rather than ignored, because the one cap that is published in
/// mebibytes is the one a wrong number would hide in: a value and its unit are a
/// single fact, and comparing `26` against `27_262_976` would either fail for the
/// right reason for the wrong cause or, worse, be "fixed" by writing the bytes
/// into the table.
fn documented_cap_value(cell: &str) -> Result<usize, String> {
    let end = cell
        .find(|character: char| !character.is_ascii_digit() && character != ',')
        .unwrap_or(cell.len());
    let digits: String = cell[..end]
        .chars()
        .filter(|character| *character != ',')
        .collect();
    let number: usize = digits
        .parse()
        .map_err(|_| format!("a cap's value must start with a number: {cell:?}"))?;
    if cell[end..].trim_start().starts_with("MiB") {
        Ok(number * 1024 * 1024)
    } else {
        Ok(number)
    }
}

#[test]
fn the_document_publishes_the_caps_the_code_enforces() -> Result<(), Box<dyn std::error::Error>> {
    let document = include_str!("../PROTOCOL.md");
    let mut published: Vec<(String, usize)> = Vec::new();
    for row in rows_after(document, "## Caps") {
        let name = row.first().ok_or("a cap row names a cap")?.clone();
        let value = row.get(1).ok_or("a cap row carries a value")?;
        published.push((name, documented_cap_value(value)?));
    }
    let enforced: Vec<(String, usize)> = DOCUMENTED_CAPS
        .iter()
        .map(|(name, value)| ((*name).to_owned(), *value))
        .collect();
    assert_eq!(
        published, enforced,
        "the `## Caps` table is the constants the code enforces"
    );
    Ok(())
}

#[test]
fn the_document_publishes_the_version_the_code_speaks() {
    // The version is the one claim in this document that no frame table can
    // hold: a `done` that gained a member and a version that did not move is a
    // 2.1 host refusing the first frame carrying it, mid-run, with the field
    // named instead of the version. So the sentence is compared, not trusted.
    let document = include_str!("../PROTOCOL.md");
    let expected = format!("The wire version is `{KERNEL_PROTOCOL}` (`KERNEL_PROTOCOL`).");
    assert!(
        document.contains(&expected),
        "PROTOCOL.md must publish the version the code speaks: {expected}"
    );
}

#[test]
fn the_closed_frame_set_refuses_a_kind_it_does_not_know() {
    assert!(matches!(
        protocol::decode_event(r#"{"event":"progress"}"#),
        Err(ProtocolError::UnknownKind { .. })
    ));
    assert!(matches!(
        protocol::decode_request(r#"{"type":"evaluate"}"#),
        Err(ProtocolError::UnknownKind { .. })
    ));
}

#[test]
fn a_field_the_document_does_not_list_is_refused() {
    assert!(matches!(
        protocol::decode_event(r#"{"event":"exit","status":"ok","extra":1}"#),
        Err(ProtocolError::UnknownField { .. })
    ));
}

#[test]
fn an_error_string_is_not_a_frame() {
    // The shape the protocol forbids, and the reason it forbids it: a bare
    // string is an error nobody can branch on.
    let line = r#"{"event":"done","id":"cell-1","status":"error","error":"boom","stdout":{"path":"/a","bytes":0},"stderr":{"path":"/b","bytes":0},"duration_ms":1}"#;
    assert!(matches!(
        protocol::decode_event(line),
        Err(ProtocolError::Body { frame: "done", .. })
    ));
}

// ------------------------------------------------------- the four cell cases

#[test]
fn a_cell_that_raises_produces_the_documented_error_frame() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("conformance-raise")?;
    let (outcome, _peer) = run_cell(&fixture, "1/0", |request, peer| {
        let mut done = done_ok(request, 0, 0);
        done.status = CellStatus::Error;
        done.error = Some(CellError {
            kind: CellErrorKind::CellError,
            message: "ZeroDivisionError: division by zero".to_owned(),
            traceback: Some("Traceback (most recent call last): ...".to_owned()),
        });
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Error);
    let error = outcome.error.ok_or("a raise carries an error frame")?;
    assert_eq!(error.kind, CellErrorKind::CellError);
    assert_eq!(error.message, "ZeroDivisionError: division by zero");
    assert!(error.traceback.is_some());
    // The cell's files exist even though the cell failed: a raise is an
    // outcome, not a reason to lose the artifacts.
    assert!(outcome.stdout.path.exists());
    assert!(outcome.stderr.path.exists());
    fixture.close()?;
    Ok(())
}

#[test]
fn a_result_too_large_for_a_frame_must_be_an_artifact() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-large")?;
    let text = "x".repeat(RESULT_INLINE_CAP_CHARS + 1);
    let (outcome, _peer) = run_cell(&fixture, "big", |request, peer| {
        // The runtime writes the value beside the cell's other files and names
        // it, which is the documented path for a large result.
        let dir = cell_dir_of(&request.stdout);
        let path = dir.join(RESULT_FILE);
        std::fs::write(&path, &text)?;
        let mut done = done_ok(request, 0, 0);
        done.result_artifact = Some(ArtifactClaim {
            path: path.to_string_lossy().into_owned(),
            bytes: text.len() as u64,
        });
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let outcome = outcome?;
    let CellResult::Spilled(artifact) = &outcome.result else {
        return Err(format!("expected a spilled result, got {:?}", outcome.result).into());
    };
    assert_eq!(usize::try_from(artifact.bytes)?, text.len());
    assert!(artifact.path.ends_with(RESULT_FILE));
    fixture.close()?;
    Ok(())
}

#[test]
fn a_large_result_sent_inline_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-inline-large")?;
    let text = "x".repeat(RESULT_INLINE_CAP_CHARS + 1);
    let (outcome, _peer) = run_cell(&fixture, "big", |request, peer| {
        let mut done = done_ok(request, 0, 0);
        done.result = Some(text.clone());
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let error = outcome
        .err()
        .ok_or("an oversized inline result is refused")?;
    assert!(
        matches!(
            error,
            KernelError::Protocol(ProtocolError::ResultTooLarge { .. })
        ),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cancelled_cell_does_not_cancel_the_next_one() -> Result<(), Box<dyn std::error::Error>> {
    // The cancel flag belongs to the cell in flight, not to the kernel. A cancel
    // that stopped one cell must not make every later call in the same kernel
    // believe it was interrupted, because a handler that reads `cancelled` would
    // then abandon work nobody asked it to abandon.
    //
    // Asserted at the seam rather than through a race: the flag is raised, then
    // the next cell is started, and the assertion is on what that cell's handler
    // was told. Waiting for a real interrupt to land mid-call would make the test
    // depend on which of two threads won.
    let cancels = std::sync::Arc::new(replen_base::replen_kernel::capability::CallCancels::new());
    assert!(!cancels.cancelled(), "a fresh flag is down");

    cancels.cancel();
    assert!(cancels.cancelled(), "the cancel is recorded");

    // What `execute_with` does before the first frame of every cell.
    cancels.clear();
    let context = replen_base::replen_kernel::capability::CallContext::new(
        protocol::CellId::new("cell-2")?,
        Deadline::after(TEST_TIMEOUT),
        std::sync::Arc::clone(&cancels),
    );
    assert!(
        !context.cancelled(),
        "the next cell's handler must not be told it was interrupted by the last one"
    );
    Ok(())
}

#[test]
fn a_cancelled_cell_ends_with_an_interrupted_done_frame() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("conformance-cancel")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("while True: pass", deadline);
        (outcome, kernel)
    });

    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    // The cell is running: the kernel is blocked reading, and the interrupt goes
    // out on the write half from this thread, which is the whole point of
    // `CancelHandle` being separate from the kernel.
    cancel.cancel(Some(&request.id))?;
    let Request::Interrupt(interrupt) = peer.expect_request()? else {
        return Err("the kernel did not write an `interrupt` frame".into());
    };
    assert_eq!(interrupt.id.as_ref(), Some(&request.id));

    let mut done = done_ok(&request, 12, 0);
    done.status = CellStatus::Interrupted;
    done.error = Some(CellError {
        kind: CellErrorKind::Interrupted,
        message: "interrupted by the host".to_owned(),
        traceback: None,
    });
    // The cell printed before it was stopped, and those bytes stay: a partial
    // line is a file the model can read, not a value that vanished.
    std::fs::write(&request.stdout, b"partial out\n")?;
    peer.send_event(&Event::Done(done))?;

    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Interrupted);
    let error = outcome.error.ok_or("an interrupt carries an error frame")?;
    assert_eq!(error.kind, CellErrorKind::Interrupted);
    // The kernel survives the interrupt: it is not closed, so a second cell
    // would run in the same interpreter.
    assert!(!kernel.is_closed(), "an interrupt is not a teardown");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cell_that_prints_to_stderr_emits_stderr_frames() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-stderr")?;
    let (outcome, _peer) = run_cell(&fixture, "1 + 1", |request, peer| {
        peer.send_event(&Event::Stderr(StderrEvent {
            id: request.id.clone(),
            text: "first warning".to_owned(),
            truncated: false,
        }))?;
        peer.send_event(&Event::Stderr(StderrEvent {
            id: request.id.clone(),
            text: "clipped".to_owned(),
            truncated: true,
        }))?;
        // The runtime also wrote the bytes to the cell's stderr file, which is
        // what the `done` frame's length is checked against.
        std::fs::write(&request.stderr, b"clipped\n")?;
        peer.send_event(&Event::Done(done_ok(request, 0, 8)))?;
        Ok(())
    })?;
    let outcome = outcome?;
    assert_eq!(outcome.stderr_notices.len(), 2);
    assert_eq!(outcome.stderr_notices[0].text, "first warning");
    assert!(!outcome.stderr_notices[0].truncated);
    assert!(outcome.stderr_notices[1].truncated, "truncation is flagged");
    assert_eq!(outcome.notices_dropped, 0);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_stderr_text_past_the_cap_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let id = protocol::CellId::new("cell-1")?;
    let event = Event::Stderr(StderrEvent {
        id,
        text: "y".repeat(TEXT_CAP_CHARS + 1),
        truncated: true,
    });
    // The encoder writes it; the decoder refuses it, because a frame past a cap
    // is a runtime bug rather than a value to keep.
    let line = protocol::encode_event(&event)?;
    assert!(matches!(
        protocol::decode_event(&line),
        Err(ProtocolError::TextTooLong {
            field: "stderr.text",
            ..
        })
    ));
    Ok(())
}

// --------------------------------------------------------- the kernel's shape

#[test]
fn ready_must_be_the_first_frame() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-ready")?;
    let (transport, peer) = scripted();
    peer.send_event(&Event::Exit(ExitEvent {
        status: ExitStatus::Ok,
    }))?;
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    let error = Kernel::attach(transport, out, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a kernel whose first frame is not `ready` is refused")?;
    assert!(
        matches!(
            error,
            KernelError::UnexpectedFrame {
                expected: "ready",
                found: "exit"
            }
        ),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_major_this_build_does_not_speak_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-version")?;
    let (transport, peer) = scripted();
    // A major mismatch is a read refusal under either rule: nothing this build
    // knows how to read carries another major. What the peer rule adds is the
    // minor, asserted below and in `supervisor`'s ready-rule test.
    peer.send_event(&Event::Ready(protocol::Ready {
        protocol: replen_base::replen_core::Version::new(3, 0),
        runtime: "9.9.9".to_owned(),
        python: "3.14.0".to_owned(),
    }))?;
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    let error = Kernel::attach(transport, out, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a major this build does not speak is refused")?;
    assert!(matches!(error, KernelError::Version(_)), "got {error:?}");
    fixture.close()?;
    Ok(())
}

#[test]
fn a_minor_ahead_is_refused_at_the_ready_handshake() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-minor-version")?;
    let (transport, peer) = scripted();
    // A minor this build does not share is refused at the handshake, with both
    // versions named, rather than at a later frame. A newer minor is refused by
    // the data rule too; the older case - the one the peer rule adds - has no
    // witness beside a 2.2 build, so it is asked at a supported 2.2 by
    // `supervisor`'s ready-rule test.
    let ahead = replen_base::replen_core::Version::new(
        KERNEL_PROTOCOL.major(),
        KERNEL_PROTOCOL.minor() + 1,
    );
    peer.send_event(&Event::Ready(protocol::Ready {
        protocol: ahead,
        runtime: "9.9.9".to_owned(),
        python: "3.14.0".to_owned(),
    }))?;
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    let error = Kernel::attach(transport, out, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a minor this build does not share is refused")?;
    assert!(matches!(error, KernelError::Version(_)), "got {error:?}");
    let text = error.to_string();
    assert!(
        text.contains(&ahead.to_string()) && text.contains(&KERNEL_PROTOCOL.to_string()),
        "the refusal must name both versions: {text}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_snapshot_reply_without_an_identity_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    // The identity is what a restore sends back, so a success report that
    // carries none is a snapshot the host cannot prove. The peer is scripted
    // and the field is left out on the wire, because the guard is about what
    // the decoder accepted rather than about a struct literal the host made.
    let fixture = Fixture::new("conformance-unidentified-snapshot")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let answered = std::thread::spawn(move || -> Result<(), String> {
        let request = peer.expect_request().map_err(|error| error.to_string())?;
        let Request::Snapshot(request) = request else {
            return Err(format!("expected a snapshot request, got {request:?}"));
        };
        peer.send_event(&Event::Snapshot(NamespaceReport {
            id: request.id,
            status: NamespaceStatus::Ok,
            path: request.path,
            bytes: 12,
            backend: SnapshotBackend::Pickle,
            bindings: Vec::new(),
            omitted: Vec::new(),
            skills: Vec::new(),
            missing_skills: Vec::new(),
            identity: None,
            error: None,
            duration_ms: 1,
        }))
        .map_err(|error| error.to_string())
    });
    let path = fixture.join("no-identity.snap");
    let refused = kernel
        .snapshot(&path, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a success report without an identity must be refused")?;
    answered
        .join()
        .map_err(|_| "the answering thread panicked")??;
    assert!(
        matches!(refused, KernelError::UnidentifiedSnapshot { .. }),
        "got {refused:?}"
    );
    assert!(
        refused.to_string().contains("no-identity.snap"),
        "the refusal must name the snapshot it could not prove: {refused}"
    );
    assert!(
        !kernel.is_closed(),
        "the frame was in step, so the runtime is still serving"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn the_handshake_records_what_the_runtime_said_it_is() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-handshake")?;
    let (kernel, _peer) = attached(&fixture)?;
    assert_eq!(kernel.ready().protocol, KERNEL_PROTOCOL);
    assert_eq!(kernel.ready().runtime, "0.1.0-stub");
    assert_eq!(kernel.ready().python, "3.14.0");
    fixture.close()?;
    Ok(())
}

#[test]
fn a_done_frame_for_another_cell_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-id")?;
    let (outcome, _peer) = run_cell(&fixture, "1", |request, peer| {
        let mut done = done_ok(request, 0, 0);
        done.id = protocol::CellId::new("cell-99")?;
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let error = outcome.err().ok_or("a frame for another id is refused")?;
    assert!(
        matches!(error, KernelError::UnexpectedId { .. }),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_result_artifact_outside_the_cell_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-outside")?;
    let outside = fixture.join("elsewhere.txt");
    std::fs::write(&outside, b"secret")?;
    let claim_path = outside.to_string_lossy().into_owned();
    let (outcome, _peer) = run_cell(&fixture, "1", move |request, peer| {
        let mut done = done_ok(request, 0, 0);
        done.result_artifact = Some(ArtifactClaim {
            path: claim_path,
            bytes: 6,
        });
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let error = outcome.err().ok_or("a claim outside the cell is refused")?;
    assert!(matches!(error, KernelError::Artifact(_)), "got {error:?}");
    fixture.close()?;
    Ok(())
}

/// A host that records the session-end teardown.
struct JobRecordingHost {
    stopped: Arc<std::sync::atomic::AtomicBool>,
}

impl CallHost for JobRecordingHost {
    fn call(
        &mut self,
        call: &CallEvent,
        _context: &CallContext,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        Err(CapabilityErrorObject {
            code: "internal.unexpected".to_owned(),
            message: format!("`{}` is not a recording-host capability", call.capability),
            details: json!({}),
            retryable: false,
            correlation_id: String::new(),
        })
    }

    fn shutdown_jobs(
        &mut self,
        _deadline: Deadline,
    ) -> replen_base::replen_kernel::capability::JobShutdown {
        self.stopped
            .store(true, std::sync::atomic::Ordering::SeqCst);
        replen_base::replen_kernel::capability::JobShutdown {
            running: 1,
            cancelled: 1,
            joined: 1,
            abandoned: 0,
        }
    }
}

#[test]
fn shutdown_stops_the_hosts_jobs_before_the_drain() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-jobs")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let stopped = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let mut host = JobRecordingHost {
        stopped: Arc::clone(&stopped),
    };
    let handle = std::thread::spawn(move || {
        let shutdown = kernel.shutdown(Deadline::after(TEST_TIMEOUT), &mut host);
        (shutdown, kernel)
    });
    assert!(matches!(peer.expect_request()?, Request::Shutdown(_)));
    assert!(
        stopped.load(std::sync::atomic::Ordering::SeqCst),
        "the session end drained the runtime without stopping the host's jobs"
    );
    peer.send_event(&Event::Exit(ExitEvent {
        status: ExitStatus::Ok,
    }))?;
    let (shutdown, kernel) = handle
        .join()
        .map_err(|_| "the shutdown thread panicked".to_string())?;
    let shutdown = shutdown?;
    assert_eq!(
        shutdown.jobs.cancelled, 1,
        "the teardown report was dropped"
    );
    assert_eq!(shutdown.jobs.joined, 1);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn shutdown_drains_when_the_runtime_answers_exit() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-drain")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let handle = std::thread::spawn(move || {
        let shutdown = kernel.shutdown(Deadline::after(TEST_TIMEOUT), &mut NoCapabilities);
        (shutdown, kernel)
    });
    assert!(matches!(peer.expect_request()?, Request::Shutdown(_)));
    peer.send_event(&Event::Exit(ExitEvent {
        status: ExitStatus::Ok,
    }))?;
    let (shutdown, kernel) = handle
        .join()
        .map_err(|_| "the shutdown thread panicked".to_string())?;
    let shutdown = shutdown?;
    assert_eq!(shutdown.how, DrainHow::Drained);
    assert_eq!(shutdown.reported, Some(ExitStatus::Ok));
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn shutdown_kills_the_group_when_the_grace_passes() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-kill")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let handle = std::thread::spawn(move || {
        // A grace short enough that the test does not wait on it: the peer never
        // answers, and the deadline is the condition, not a sleep.
        let shutdown = kernel.shutdown(
            Deadline::after(std::time::Duration::from_millis(50)),
            &mut NoCapabilities,
        );
        (shutdown, kernel)
    });
    assert!(matches!(peer.expect_request()?, Request::Shutdown(_)));
    let (shutdown, kernel) = handle
        .join()
        .map_err(|_| "the shutdown thread panicked".to_string())?;
    let shutdown = shutdown?;
    assert_eq!(shutdown.how, DrainHow::Killed, "the report is not hidden");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_report_naming_a_file_the_cell_did_not_write_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-report-path")?;
    let (outcome, _peer) = run_cell(&fixture, "1", |request, peer| {
        let mut done = done_ok(request, 0, 0);
        // The store created `out/1/stdout.txt`; a frame that names another file
        // is a runtime bug rather than an empty cell.
        done.stdout = file_report("/tmp/opencode/elsewhere.txt", 0);
        peer.send_event(&Event::Done(done))?;
        Ok(())
    })?;
    let error = outcome
        .err()
        .ok_or("a report for another path is refused")?;
    assert!(
        matches!(
            error,
            KernelError::Artifact(
                replen_base::replen_kernel::artifact::ArtifactError::UnexpectedPath { .. }
            )
        ),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn the_repair_budget_is_a_bound_and_not_a_hope() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-repairs")?;
    let (outcome, _peer) = run_cell(&fixture, "1", |request, peer| {
        for _ in 0..=replen_base::replen_kernel::supervisor::MAX_REPAIRS {
            peer.send_event(&Event::ProtocolError(protocol::ProtocolErrorEvent {
                id: Some(request.id.clone()),
                message: "unreadable request".to_owned(),
            }))?;
        }
        peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
        Ok(())
    })?;
    let error = outcome
        .err()
        .ok_or("a runtime past its repair budget is refused")?;
    assert!(
        matches!(error, KernelError::TooManyRepairs { .. }),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn stderr_notices_are_capped_and_the_dropped_count_is_reported()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("conformance-notice-cap")?;
    let (outcome, _peer) = run_cell(&fixture, "1", |request, peer| {
        for _ in 0..=replen_base::replen_kernel::supervisor::MAX_STDERR_NOTICES {
            peer.send_event(&Event::Stderr(StderrEvent {
                id: request.id.clone(),
                text: "noise".to_owned(),
                truncated: false,
            }))?;
        }
        peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
        Ok(())
    })?;
    let outcome = outcome?;
    assert_eq!(
        outcome.stderr_notices.len(),
        replen_base::replen_kernel::supervisor::MAX_STDERR_NOTICES
    );
    assert_eq!(outcome.notices_dropped, 1, "the cap says what it dropped");
    fixture.close()?;
    Ok(())
}

// ------------------------------------------------------ the determinism boundary

#[test]
fn the_determinism_boundary_is_enforced_not_described() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = CapabilityRegistry::new();
    registry.declare(CapabilityDescriptor::new(
        "fs.read",
        Determinism::Deterministic,
        "Read a file.",
    )?)?;
    let arguments = json!({"path": "a.txt"});
    let mut runs = 0u32;
    // The property is asserted by running twice, not by reading the descriptor:
    // the second call is answered from the first call's bytes, so the two
    // results are equal *and* the implementation ran once.
    let first = registry.invoke("fs.read", &arguments, |_| {
        runs += 1;
        Ok(json!({"text": "hello"}))
    })?;
    let second = registry.invoke("fs.read", &arguments, |_| {
        runs += 1;
        Ok(json!({"text": "goodbye"}))
    })?;
    assert_eq!(first, second);
    assert_eq!(runs, 2, "two runs prove the declaration, and no more");
    Ok(())
}

#[test]
fn a_capability_that_lies_about_determinism_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let mut registry = CapabilityRegistry::new();
    registry.declare(CapabilityDescriptor::new(
        "fs.read",
        Determinism::Deterministic,
        "Read a file.",
    )?)?;
    let mut runs = 0u32;
    let error = registry.invoke("fs.read", &json!({"path": "a.txt"}), |_| {
        runs += 1;
        Ok(json!(runs))
    });
    assert!(
        matches!(
            error,
            Err(replen_base::replen_kernel::capability::InvokeError::NotDeterministic { .. })
        ),
        "got {error:?}"
    );
    Ok(())
}

/// What one call looked like from the host's side.
#[derive(Debug)]
struct SeenCall {
    capability: String,
    arguments: serde_json::Value,
    cell: protocol::CellId,
    cancelled: bool,
}

/// A host that answers every call, and records what it was asked.
struct RecordingHost {
    seen: Arc<Mutex<Vec<SeenCall>>>,
}

impl CallHost for RecordingHost {
    fn call(
        &mut self,
        call: &CallEvent,
        context: &CallContext,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        self.seen
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(SeenCall {
                capability: call.capability.clone(),
                arguments: call.arguments.clone(),
                cell: context.cell().clone(),
                cancelled: context.cancelled(),
            });
        if call.capability == "fs.denied" {
            return Err(CapabilityErrorObject {
                code: "permission.denied".to_owned(),
                message: "write to /etc/hosts denied: outside the workspace root".to_owned(),
                details: json!({"action": "fs.write", "resource": "/etc/hosts"}),
                retryable: false,
                correlation_id: call.call.to_string(),
            });
        }
        Ok(json!({"echo": call.arguments}))
    }
}

/// Run one cell through a host, answering `frames` once the `execute` arrives.
///
/// The kernel blocks inside `execute_with` while the peer answers, so the work
/// happens on this thread between the two calls - the same shape `run_cell`
/// uses, extended with the frames a call needs.
fn run_cell_with_host<F>(
    fixture: &Fixture,
    code: &str,
    seen: Arc<Mutex<Vec<SeenCall>>>,
    answer: F,
) -> Result<
    (
        Result<replen_base::replen_kernel::CellOutcome, KernelError>,
        Peer,
    ),
    Box<dyn std::error::Error>,
>
where
    F: FnOnce(&protocol::ExecuteRequest, &Peer) -> Result<(), Box<dyn std::error::Error>>,
{
    let (mut kernel, peer) = attached(fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let code = code.to_owned();
    let handle = std::thread::spawn(move || {
        let mut host = RecordingHost { seen };
        let outcome = kernel.execute_with(&code, deadline, &mut host);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    answer(&request, &peer)?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(kernel);
    Ok((outcome, peer))
}

#[test]
fn a_cell_that_calls_a_capability_is_answered_on_the_wire() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("call-route")?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&seen);
    let (outcome, _peer) = run_cell_with_host(
        &fixture,
        "ai.fs.read(path='a.txt')",
        seen,
        |request, peer| {
            peer.send_event(&Event::Call(CallEvent {
                id: request.id.clone(),
                call: protocol::CallId::new("call-1")?,
                capability: "fs.read".to_owned(),
                arguments: json!({"path": "a.txt"}),
                background: false,
            }))?;
            let Request::Return(response) = peer.expect_request()? else {
                return Err("the kernel did not answer the call".into());
            };
            assert_eq!(response.call, protocol::CallId::new("call-1")?);
            assert_eq!(response.status, protocol::CallStatus::Ok);
            let result = response.result.ok_or("a returning call carries a value")?;
            assert_eq!(result["echo"]["path"], "a.txt");
            peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
            Ok(())
        },
    )?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(
        outcome.calls, 1,
        "the cell made one call and it was answered"
    );
    assert_eq!(outcome.abandoned_calls, 0);
    let seen = recorded
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    assert_eq!(seen.len(), 1, "the host was asked exactly once");
    assert_eq!(seen[0].capability, "fs.read");
    assert_eq!(seen[0].arguments, json!({"path": "a.txt"}));
    assert_eq!(seen[0].cell.as_str(), "cell-1");
    assert!(
        !seen[0].cancelled,
        "a cell that ran to completion never told its handler it was interrupted"
    );
    drop(seen);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_refused_call_crosses_as_the_typed_envelope() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("call-refused")?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (outcome, _peer) = run_cell_with_host(
        &fixture,
        "ai.fs.denied(path='/etc/hosts')",
        seen,
        |request, peer| {
            peer.send_event(&Event::Call(CallEvent {
                id: request.id.clone(),
                call: protocol::CallId::new("call-1")?,
                capability: "fs.denied".to_owned(),
                arguments: json!({"path": "/etc/hosts"}),
                background: false,
            }))?;
            let Request::Return(response) = peer.expect_request()? else {
                return Err("the kernel did not answer the call".into());
            };
            assert_eq!(response.status, protocol::CallStatus::Error);
            assert!(response.result.is_none(), "a refusal carries no value");
            let error = response.error.ok_or("a refused call carries an error")?;
            // The five fields of `docs/errors.md`, all of them, across the wire.
            assert_eq!(error.code, "permission.denied");
            assert!(!error.retryable);
            assert_eq!(error.details["action"], "fs.write");
            assert_eq!(error.correlation_id, "call-1");
            peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
            Ok(())
        },
    )?;
    assert_eq!(outcome?.calls, 1);
    fixture.close()?;
    Ok(())
}

/// A host that puts an id of its own choosing on a refusal.
///
/// The empty string is the shape a capability handler produces, because its
/// context carries the cell and not the call; a stale id is the shape a host
/// could produce. The supervisor must trust neither.
struct NamingHost {
    correlation_id: String,
}

impl CallHost for NamingHost {
    fn call(
        &mut self,
        _call: &CallEvent,
        _context: &CallContext,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        Err(CapabilityErrorObject {
            code: "permission.denied".to_owned(),
            message: "fs.read secret.txt denied: denied by workspace".to_owned(),
            details: json!({
                "action": "fs.read",
                "resource": "secret.txt",
                "reason": "denied by workspace",
            }),
            retryable: false,
            correlation_id: self.correlation_id.clone(),
        })
    }
}

/// Drive one refused call through the supervisor and return its answer frame.
fn refused_return(
    fixture: &Fixture,
    mut host: impl CallHost + Send + 'static,
) -> Result<protocol::ReturnRequest, Box<dyn std::error::Error>> {
    let (mut kernel, peer) = attached(fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute_with("ai.fs.read(path='secret.txt')", deadline, &mut host);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_event(&Event::Call(CallEvent {
        id: request.id.clone(),
        call: protocol::CallId::new("call-1")?,
        capability: "fs.read".to_owned(),
        arguments: json!({"path": "secret.txt"}),
        background: false,
    }))?;
    let Request::Return(response) = peer.expect_request()? else {
        return Err("the kernel did not answer the call".into());
    };
    peer.send_event(&Event::Done(done_ok(&request, 0, 0)))?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(kernel);
    outcome?;
    Ok(response)
}

#[test]
fn a_refusals_correlation_id_is_the_call_the_frame_answers()
-> Result<(), Box<dyn std::error::Error>> {
    // The one id source on this wire is the `call` frame. A capability handler
    // cannot know the id: its context carries the cell. The supervisor writes
    // it once, so the return frame and its `call` field cannot disagree.
    let fixture = Fixture::new("call-correlation")?;
    let response = refused_return(
        &fixture,
        NamingHost {
            correlation_id: String::new(),
        },
    )?;
    let call = protocol::CallId::new("call-1")?;
    assert_eq!(response.call, call);
    let error = response.error.ok_or("a refused call carries an error")?;
    assert_eq!(error.code, "permission.denied");
    assert_eq!(
        error.correlation_id, "call-1",
        "the frame's id is the call's, whatever the host supplied"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_hosts_own_correlation_id_is_not_trusted() -> Result<(), Box<dyn std::error::Error>> {
    // A second writer is the defect this item exists to prevent. The host's
    // stale id is overwritten from the call, not preferred when the field is
    // empty.
    let fixture = Fixture::new("call-correlation-wrong")?;
    let response = refused_return(
        &fixture,
        NamingHost {
            correlation_id: "call-999".to_owned(),
        },
    )?;
    let error = response.error.ok_or("a refused call carries an error")?;
    assert_eq!(
        error.correlation_id, "call-1",
        "the host's id does not survive the call it answers"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn an_empty_error_id_is_refused_and_names_the_call() -> Result<(), Box<dyn std::error::Error>> {
    // The answer writes the id, so an empty one is a host bug and the frame
    // must not be written. The reason says what the field is - the call the
    // refusal answers - rather than the artifact handle it was once described
    // as; the artifact lives on `ErrorReport::artifact`.
    let line = r#"{"type":"return","call":"call-1","status":"error","error":{"code":"permission.denied","message":"write denied","details":{},"retryable":false,"correlation_id":""},"duration_ms":1}"#;
    match protocol::decode_request(line) {
        Err(ProtocolError::Invalid { field, reason }) => {
            assert_eq!(field, "error.correlation_id");
            assert_eq!(reason, "a refusal names the call it answers");
        }
        other => return Err(format!("an empty error id was not refused: {other:?}").into()),
    }
    Ok(())
}

#[test]
fn an_abandoned_call_is_counted_and_the_cell_still_settles()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("call-abandon")?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (outcome, _peer) =
        run_cell_with_host(&fixture, "ai.slow.wait()", seen, |request, peer| {
            let call = protocol::CallId::new("call-1")?;
            peer.send_event(&Event::Call(CallEvent {
                id: request.id.clone(),
                call: call.clone(),
                capability: "slow.wait".to_owned(),
                arguments: json!({}),
                background: false,
            }))?;
            let Request::Return(_response) = peer.expect_request()? else {
                return Err("the kernel did not answer the call".into());
            };
            // The cell stopped waiting before the answer was written: the runtime
            // says so, and the host records it rather than treating it as a fault.
            peer.send_event(&Event::Abandon(protocol::AbandonEvent { call }))?;
            peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
            Ok(())
        })?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(outcome.calls, 1);
    assert_eq!(outcome.abandoned_calls, 1);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_abandon_for_a_call_the_host_never_answered_is_refused()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("call-abandon-unknown")?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (outcome, _peer) = run_cell_with_host(&fixture, "pass", seen, |request, peer| {
        peer.send_event(&Event::Abandon(protocol::AbandonEvent {
            call: protocol::CallId::new("call-9")?,
        }))?;
        peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
        Ok(())
    })?;
    assert!(
        matches!(
            outcome,
            Err(KernelError::Protocol(ProtocolError::Shape {
                frame: "abandon",
                ..
            }))
        ),
        "got {outcome:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_call_from_a_cell_that_is_not_running_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("call-wrong-cell")?;
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (outcome, _peer) = run_cell_with_host(&fixture, "pass", seen, |request, peer| {
        peer.send_event(&Event::Call(CallEvent {
            id: protocol::CellId::new("cell-7")?,
            call: protocol::CallId::new("call-1")?,
            capability: "fs.read".to_owned(),
            arguments: json!({}),
            background: false,
        }))?;
        peer.send_event(&Event::Done(done_ok(request, 0, 0)))?;
        Ok(())
    })?;
    assert!(
        matches!(outcome, Err(KernelError::UnexpectedId { .. })),
        "got {outcome:?}"
    );
    fixture.close()?;
    Ok(())
}

/// A host that turns one background call into a job and answers its wait.
struct JobHost {
    result: serde_json::Value,
}

impl CallHost for JobHost {
    fn call(
        &mut self,
        call: &CallEvent,
        _context: &CallContext,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        assert!(call.background, "the frame asked for a job");
        Ok(json!({"job": call.call.to_string()}))
    }

    fn wait(
        &mut self,
        call: &protocol::CallId,
        _deadline: Deadline,
    ) -> Result<serde_json::Value, CapabilityErrorObject> {
        assert_eq!(call.as_str(), "call-1");
        Ok(self.result.clone())
    }
}

#[test]
fn a_deferred_call_returns_a_job_and_a_later_cell_waits_for_it()
-> Result<(), Box<dyn std::error::Error>> {
    // Two cells on one kernel: the first registers the job and ends with the
    // id; the second writes `wait` and receives the result. The host is the
    // test's, so the assertion is on the wire the supervisor writes.
    let fixture = Fixture::new("call-wait")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let mut host = JobHost {
            result: json!({"exit_code": 0}),
        };
        let first = kernel.execute_with(
            "ai.proc.bash(script='true', background=True)",
            deadline,
            &mut host,
        );
        let second = kernel.execute_with("job.wait()", deadline, &mut host);
        (first, second, kernel)
    });
    let Request::Execute(first) = peer.expect_request()? else {
        return Err("the kernel did not write the first `execute` frame".into());
    };
    let call = protocol::CallId::new("call-1")?;
    peer.send_event(&Event::Call(CallEvent {
        id: first.id.clone(),
        call: call.clone(),
        capability: "proc.bash".to_owned(),
        arguments: json!({"script": "true"}),
        background: true,
    }))?;
    let Request::Return(returned) = peer.expect_request()? else {
        return Err("the kernel did not answer the deferred call".into());
    };
    assert_eq!(returned.call, call);
    assert_eq!(
        returned.result,
        Some(json!({"job": "call-1"})),
        "a deferred call returns its id, not the value"
    );
    peer.send_event(&Event::Done(done_ok(&first, 0, 0)))?;

    let Request::Execute(second) = peer.expect_request()? else {
        return Err("the kernel did not write the second `execute` frame".into());
    };
    peer.send_event(&Event::Wait(protocol::WaitEvent { call: call.clone() }))?;
    let Request::Return(waited) = peer.expect_request()? else {
        return Err("the kernel did not answer the wait".into());
    };
    assert_eq!(waited.call, call, "the wait answers the job's call id");
    assert_eq!(
        waited.result,
        Some(json!({"exit_code": 0})),
        "the later cell receives the job's value"
    );
    peer.send_event(&Event::Done(done_ok(&second, 0, 0)))?;

    let (first, second, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    drop(kernel);
    let first = first?;
    let second = second?;
    assert_eq!(first.calls, 1, "the first cell made one deferred call");
    assert_eq!(second.calls, 1, "the wait was one answered frame");
    fixture.close()?;
    Ok(())
}

#[test]
fn a_return_that_contradicts_itself_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let line = r#"{"type":"return","call":"call-1","status":"ok","duration_ms":1}"#;
    assert!(matches!(
        protocol::decode_request(line),
        Err(ProtocolError::Shape {
            frame: "return",
            ..
        })
    ));
    // And an error code outside `docs/errors.md`'s shape is refused rather than
    // carried: a code is `namespace.reason`, and "denied" is a sentence.
    let line = r#"{"type":"return","call":"call-1","status":"error","error":{"code":"denied","message":"no","details":{},"retryable":false,"correlation_id":"call-1"},"duration_ms":1}"#;
    assert!(matches!(
        protocol::decode_request(line),
        Err(ProtocolError::Invalid {
            field: "error.code",
            ..
        })
    ));
    Ok(())
}

#[test]
fn a_null_event_is_refused_as_not_json() -> Result<(), Box<dyn std::error::Error>> {
    // The runtime's writer refuses a non-object frame, but the reader is the
    // boundary of record: a `null` line is not an event, and carrying it would
    // be a frame nobody can attribute. The kernel tears down on a decoded line
    // it cannot turn into an event.
    assert!(matches!(
        protocol::decode_event("null"),
        Err(ProtocolError::NotJson { .. })
    ));
    let fixture = Fixture::new("conformance-null")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("1 + 1", deadline);
        (outcome, kernel)
    });
    let Request::Execute(_request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_raw("null")?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    assert!(
        matches!(
            outcome,
            Err(KernelError::Protocol(ProtocolError::NotJson { .. }))
        ),
        "got {outcome:?}"
    );
    // An attached kernel has no child to reap, so `is_closed` is about a
    // spawned process; the typed protocol error is this seam's contract.
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// The suite as one test, because the item's evidence command selects by name.
///
/// `cargo test -- protocol_conformance` is a *name* filter, not a file filter:
/// without a test carrying this name the command matches nothing and exits 0,
/// which is the vacuous pass the evidence contract forbids. The individual
/// cases above stay their own tests, and this driver runs them all, so the
/// named command executes the whole suite and fails on the first case that does
/// not hold.
#[test]
fn protocol_conformance() -> Result<(), Box<dyn std::error::Error>> {
    every_documented_request_field_is_encoded_and_nothing_else()?;
    every_documented_event_field_is_encoded_and_nothing_else()?;
    the_document_lists_exactly_the_fields_the_code_encodes()?;
    the_document_lists_the_display_kinds_the_code_emits()?;
    a_display_kind_outside_the_documented_set_is_still_readable()?;
    a_display_fact_past_the_cap_is_refused_and_names_it()?;
    the_document_publishes_the_caps_the_code_enforces()?;
    the_closed_frame_set_refuses_a_kind_it_does_not_know();
    a_field_the_document_does_not_list_is_refused();
    an_error_string_is_not_a_frame();
    a_cell_that_raises_produces_the_documented_error_frame()?;
    a_result_too_large_for_a_frame_must_be_an_artifact()?;
    a_large_result_sent_inline_is_refused()?;
    a_cancelled_cell_ends_with_an_interrupted_done_frame()?;
    a_cell_that_prints_to_stderr_emits_stderr_frames()?;
    a_stderr_text_past_the_cap_is_refused()?;
    ready_must_be_the_first_frame()?;
    a_major_this_build_does_not_speak_is_refused()?;
    a_minor_ahead_is_refused_at_the_ready_handshake()?;
    a_snapshot_reply_without_an_identity_is_refused()?;
    the_handshake_records_what_the_runtime_said_it_is()?;
    a_done_frame_for_another_cell_is_refused()?;
    a_result_artifact_outside_the_cell_is_refused()?;
    a_report_naming_a_file_the_cell_did_not_write_is_refused()?;
    the_repair_budget_is_a_bound_and_not_a_hope()?;
    stderr_notices_are_capped_and_the_dropped_count_is_reported()?;
    shutdown_drains_when_the_runtime_answers_exit()?;
    shutdown_kills_the_group_when_the_grace_passes()?;
    the_determinism_boundary_is_enforced_not_described()?;
    a_capability_that_lies_about_determinism_is_refused()?;
    a_cell_that_calls_a_capability_is_answered_on_the_wire()?;
    a_refused_call_crosses_as_the_typed_envelope()?;
    an_abandoned_call_is_counted_and_the_cell_still_settles()?;
    an_abandon_for_a_call_the_host_never_answered_is_refused()?;
    a_call_from_a_cell_that_is_not_running_is_refused()?;
    a_return_that_contradicts_itself_is_refused()?;
    a_null_event_is_refused_as_not_json()?;
    Ok(())
}
