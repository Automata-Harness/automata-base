//! The display channel, end to end on the kernel's side.
//!
//! `ADR-0009` says a cell emits typed display facts, the client draws them, and
//! the model writes no presentation. The property this file asserts is the one
//! the item exists for:
//!
//! **a change is visible without the model saying so.** A cell calls
//! `ai.fs.edit(...)`, the capability returns the hunks it computed before it
//! wrote the bytes, and the kernel states them on the outcome - no narration, no
//! second model call, nothing the model had to remember to do.
//!
//! The negative is here too: a display kind this build has never heard of
//! crosses the wire and is *kept*, because refusing it would disconnect an older
//! client from a newer runtime.

#[path = "support/display.rs"]
mod support;

use std::sync::{Arc, Mutex};

use replen_base::replen_kernel::artifact::ArtifactStore;
use replen_base::replen_kernel::capability::{CallContext, CallHost};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::display::DISPLAY_KINDS;
use replen_base::replen_kernel::protocol::{
    self, CallEvent, CapabilityErrorObject, CellErrorKind, CellStatus, DisplayEvent, Done, Event,
    FileReport, MAX_DISPLAY_CHARS, NamespaceStatus, OmissionReason, ProtocolError, Request,
    SnapshotErrorKind,
};
use replen_base::replen_kernel::{CellResult, Kernel, KernelError, SpawnSpec};
use serde_json::{Value, json};

use support::{Fixture, Peer, TEST_TIMEOUT, ready_event, scripted};

/// A display kind this build provably does not carry.
///
/// Computed rather than written down: a test about a newer runtime's kind must
/// not start failing because this build added the name it used as the unknown
/// one.
fn unknown_display_kind() -> String {
    let mut kind = "unlisted".to_owned();
    while DISPLAY_KINDS.contains(&kind.as_str()) {
        kind.push('_');
    }
    kind
}

/// The checkout's `python/` directory, where the runtime package lives.
fn python_directory() -> std::path::PathBuf {
    std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
        .parent()
        .and_then(std::path::Path::parent)
        .map_or_else(
            || std::path::PathBuf::from("python"),
            |root| root.join("python"),
        )
}

/// A kernel started from `python3 -m replen_runtime`, writing into `out`.
fn runtime_kernel(fixture: &Fixture) -> Result<Kernel, Box<dyn std::error::Error>> {
    runtime_kernel_with(fixture, GuardrailsMode::On)
}

/// A kernel whose runtime has the cell guardrails off.
///
/// The guard tests drive dunders and the writer, not the cell language:
/// `__getattribute__` and `globals` are refused by the import policy, which
/// `REPLEN_GUARDRAILS=off` turns off for exactly this diagnostic. The runtime's own
/// guards are what the test is about.
fn unguarded_runtime_kernel(fixture: &Fixture) -> Result<Kernel, Box<dyn std::error::Error>> {
    runtime_kernel_with(fixture, GuardrailsMode::Off)
}

#[derive(Clone, Copy)]
enum GuardrailsMode {
    On,
    Off,
}

fn runtime_kernel_with(
    fixture: &Fixture,
    guardrails: GuardrailsMode,
) -> Result<Kernel, Box<dyn std::error::Error>> {
    let mut spec = SpawnSpec::new("python3").cwd(fixture.path());
    spec.args = vec!["-m".into(), "replen_runtime".into()];
    spec.env_set
        .push(("PYTHONPATH".into(), python_directory().into_os_string()));
    spec.env_set
        .push(("PYTHONDONTWRITEBYTECODE".into(), "1".into()));
    if matches!(guardrails, GuardrailsMode::Off) {
        // The diagnostic mode `policy` documents: the cell language is off and
        // the audit hook records rather than blocks, so a test can watch what
        // the runtime's own guards do with a cell that can reach a file.
        spec.env_set
            .push(("REPLEN_GUARDRAILS".into(), "off".into()));
        spec.env_set.push(("REPLEN_AUDIT".into(), "record".into()));
    }
    spec.stderr_log = fixture.join("out.kernel.stderr.log");
    let store = ArtifactStore::open_in(fixture.path(), "out")?;
    Ok(Kernel::spawn(
        &spec,
        store,
        None,
        Deadline::after(TEST_TIMEOUT),
    )?)
}

/// A kernel attached to a peer that has already said `ready`.
fn attached(fixture: &Fixture) -> Result<(Kernel, Peer), Box<dyn std::error::Error>> {
    let (transport, peer) = scripted();
    peer.send_event(&ready_event())?;
    let out = ArtifactStore::open_in(fixture.path(), "out")?;
    let kernel = Kernel::attach(transport, out, Deadline::after(TEST_TIMEOUT))?;
    Ok((kernel, peer))
}

/// A `done` frame that says `status: ok` with no value.
fn done_ok(request: &protocol::ExecuteRequest) -> Done {
    let report = FileReport {
        path: request.stdout.clone(),
        bytes: 0,
    };
    Done {
        id: request.id.clone(),
        status: CellStatus::Ok,
        result: None,
        result_artifact: None,
        error: None,
        stdout: report,
        stderr: FileReport {
            path: request.stderr.clone(),
            bytes: 0,
        },
        namespace: None,
        duration_ms: 1,
    }
}

/// A host that answers one capability with a fixed value.
struct FixedHost {
    capability: String,
    result: Value,
    calls: Arc<Mutex<u32>>,
}

impl CallHost for FixedHost {
    fn call(
        &mut self,
        call: &CallEvent,
        _context: &CallContext,
    ) -> Result<Value, CapabilityErrorObject> {
        *self
            .calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) += 1;
        assert_eq!(call.capability, self.capability);
        Ok(self.result.clone())
    }
}

/// The result `replen_base::replen_tools::fs::edit` returns, member for member.
fn edit_result() -> Value {
    json!({
        "path": "src/lib.rs",
        "line": 12,
        "column": 5,
        "removed_count": 1,
        "added_count": 2,
        "removed": ["let a = 1;"],
        "added": ["let a = 2;", "let b = 3;"],
        "clipped": false,
    })
}

#[test]
fn a_capability_emits_its_own_display_fact_without_the_model()
-> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("display-capability")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let calls = Arc::new(Mutex::new(0u32));
    let counted = Arc::clone(&calls);
    let deadline = Deadline::after(TEST_TIMEOUT);
    // The cell's whole source is the call: there is no prose in it, and no
    // second turn in which a model could describe what happened.
    let handle = std::thread::spawn(move || {
        let mut host = FixedHost {
            capability: "fs.edit".to_owned(),
            result: edit_result(),
            calls: counted,
        };
        let outcome = kernel.execute_with("ai.fs.edit(path='src/lib.rs')", deadline, &mut host);
        (outcome, kernel)
    });

    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_event(&Event::Call(CallEvent {
        id: request.id.clone(),
        call: protocol::CallId::new("call-1")?,
        capability: "fs.edit".to_owned(),
        arguments: json!({"path": "src/lib.rs", "find": "a", "replace": "b"}),
        background: false,
    }))?;
    let Request::Return(response) = peer.expect_request()? else {
        return Err("the kernel did not answer the call".into());
    };
    assert_eq!(response.status, protocol::CallStatus::Ok);
    peer.send_event(&Event::Done(done_ok(&request)))?;

    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(
        *calls
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        1,
        "one call, so nothing was run twice to narrate it"
    );
    // The fact is the capability's own reading of what it changed.
    assert_eq!(outcome.displays.len(), 1, "{:?}", outcome.displays);
    let fact = &outcome.displays[0];
    assert_eq!(fact.kind(), "diff");
    assert_eq!(fact.data()["path"], "src/lib.rs");
    assert_eq!(fact.data()["hunks"][0]["line"], 12);
    assert_eq!(fact.data()["hunks"][0]["removed"], json!(["let a = 1;"]));
    assert_eq!(
        fact.data()["hunks"][0]["added"],
        json!(["let a = 2;", "let b = 3;"])
    );
    assert_eq!(outcome.displays_dropped, 0);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// A host that refuses every call, for the display-negative test.
struct Refusing;

impl CallHost for Refusing {
    fn call(
        &mut self,
        call: &CallEvent,
        _context: &CallContext,
    ) -> Result<Value, CapabilityErrorObject> {
        Err(CapabilityErrorObject {
            code: "permission.denied".to_owned(),
            message: "write to src/lib.rs denied".to_owned(),
            details: json!({"action": "fs.edit"}),
            retryable: false,
            correlation_id: call.call.to_string(),
        })
    }
}

#[test]
fn a_refused_capability_states_no_display_fact() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("display-refused")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute_with("ai.fs.edit(path='src/lib.rs')", deadline, &mut Refusing);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_event(&Event::Call(CallEvent {
        id: request.id.clone(),
        call: protocol::CallId::new("call-1")?,
        capability: "fs.edit".to_owned(),
        arguments: json!({"path": "src/lib.rs"}),
        background: false,
    }))?;
    let Request::Return(response) = peer.expect_request()? else {
        return Err("the kernel did not answer the call".into());
    };
    assert_eq!(response.status, protocol::CallStatus::Error);
    peer.send_event(&Event::Done(done_ok(&request)))?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert!(
        outcome.displays.is_empty(),
        "nothing changed, so nothing is stated: {:?}",
        outcome.displays
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_event_from_the_runtime_is_collected_in_order() -> Result<(), Box<dyn std::error::Error>>
{
    let fixture = Fixture::new("display-events")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("ui.progress(1, 2, 'indexing')", deadline);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_event(&Event::Display(DisplayEvent {
        id: request.id.clone(),
        kind: "progress".to_owned(),
        data: json!({"done": 1, "total": 2, "label": "indexing"}),
    }))?;
    peer.send_event(&Event::Display(DisplayEvent {
        id: request.id.clone(),
        kind: "note".to_owned(),
        data: json!({"text": "halfway"}),
    }))?;
    peer.send_event(&Event::Done(done_ok(&request)))?;

    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(outcome.displays.len(), 2);
    assert_eq!(outcome.displays[0].kind(), "progress");
    assert_eq!(outcome.displays[0].data()["label"], "indexing");
    assert_eq!(outcome.displays[1].kind(), "note");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_kind_this_build_does_not_know_is_kept_not_refused()
-> Result<(), Box<dyn std::error::Error>> {
    // The forward-compatibility half of `ADR-0009` point 5: a newer runtime must
    // not disconnect an older client, so the host carries a kind it has never
    // heard of and leaves the drawing to whoever knows it. Refusing it here
    // would turn a newer runtime into a torn-down kernel.
    let fixture = Fixture::new("display-unknown")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("ui.something_new()", deadline);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    let unknown = unknown_display_kind();
    assert!(
        !DISPLAY_KINDS.contains(&unknown.as_str()),
        "the kind under test must be one this build does not know"
    );
    peer.send_event(&Event::Display(DisplayEvent {
        id: request.id.clone(),
        kind: unknown.clone(),
        data: json!({"root": "crates", "changed": 3}),
    }))?;
    peer.send_event(&Event::Done(done_ok(&request)))?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(outcome.status, CellStatus::Ok);
    assert_eq!(outcome.displays.len(), 1);
    assert_eq!(outcome.displays[0].kind(), unknown);
    assert!(
        !kernel.is_closed(),
        "an unknown kind is not a protocol failure"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_fact_past_the_cap_is_refused_by_name() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("display-too-large")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("ui.diff(...)", deadline);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    // The encoder writes it; the decoder refuses it, because a fact past the cap
    // is a runtime bug rather than a drawing to clip.
    peer.send_event(&Event::Display(DisplayEvent {
        id: request.id,
        kind: "diff".to_owned(),
        data: json!({"path": "a.txt", "hunks": ["x".repeat(MAX_DISPLAY_CHARS)]}),
    }))?;
    let (outcome, _kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let error = outcome.err().ok_or("a fact past the cap is refused")?;
    assert!(
        matches!(
            error,
            KernelError::Protocol(ProtocolError::DisplayTooLarge { cap, .. })
                if cap == MAX_DISPLAY_CHARS
        ),
        "got {error:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_fact_for_another_cell_is_refused() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("display-wrong-cell")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("ui.note('x')", deadline);
        (outcome, kernel)
    });
    let Request::Execute(_request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    peer.send_event(&Event::Display(DisplayEvent {
        id: protocol::CellId::new("cell-9")?,
        kind: "note".to_owned(),
        data: json!({"text": "not yours"}),
    }))?;
    let (outcome, _kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    assert!(
        matches!(outcome, Err(KernelError::UnexpectedId { .. })),
        "got {outcome:?}"
    );
    fixture.close()?;
    Ok(())
}

#[test]
fn the_display_fact_cap_drops_and_says_how_many() -> Result<(), Box<dyn std::error::Error>> {
    let fixture = Fixture::new("display-cap")?;
    let (mut kernel, peer) = attached(&fixture)?;
    let deadline = Deadline::after(TEST_TIMEOUT);
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute("for _ in range(300): ui.note('x')", deadline);
        (outcome, kernel)
    });
    let Request::Execute(request) = peer.expect_request()? else {
        return Err("the kernel did not write an `execute` frame".into());
    };
    let over = replen_base::replen_kernel::supervisor::MAX_DISPLAY_FACTS + 3;
    for index in 0..over {
        peer.send_event(&Event::Display(DisplayEvent {
            id: request.id.clone(),
            kind: "note".to_owned(),
            data: json!({"text": format!("fact {index}")}),
        }))?;
    }
    peer.send_event(&Event::Done(done_ok(&request)))?;
    let (outcome, kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    assert_eq!(
        outcome.displays.len(),
        replen_base::replen_kernel::supervisor::MAX_DISPLAY_FACTS
    );
    assert_eq!(outcome.displays_dropped, 3, "the cap says what it dropped");
    // The ones that survived are the first ones, in order: a transcript that
    // kept the tail would show a session that began in the middle.
    assert_eq!(outcome.displays[0].data()["text"], "fact 0");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_display_count_past_the_json_range_is_typed_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // The review finding: `_count` accepted a Python `int` beyond JSON's exact
    // range, so `ui.table(... code=10**400)` wrote a frame `serde_json`
    // refused and the kernel closed over a value the cell could have fixed.
    // The bound is in the emitter; this is the same cells through a real
    // Kernel, and the run continues afterwards.
    let fixture = Fixture::new("display-count-range")?;
    let mut kernel = runtime_kernel(&fixture)?;
    for code in [
        "ui.table([['a']], code=10**400)",
        "ui.tree('src', [{'path': 'a.rs', 'parent': 10**400}])",
        "ui.tree('src', [{'path': 'a.rs', 'added': 2**80}])",
    ] {
        let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(outcome.status, CellStatus::Error, "{code}: {outcome:?}");
        let error = outcome.error.ok_or("a refused fact carries an error")?;
        assert!(
            error.message.contains("tool.invalid_argument"),
            "{code}: {}",
            error.message
        );
        assert!(
            outcome.displays.iter().all(|fact| fact.kind() == "symbols"),
            "{code}: {:?}",
            outcome.displays
        );
        assert!(!kernel.is_closed(), "{code} tore the kernel down");
    }
    // Still serving, and a count inside the range still travels.
    let after = kernel.execute(
        "ui.table([['a']], code=0)\n1 + 1",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(after.status, CellStatus::Ok, "{after:?}");
    assert_eq!(after.displays.len(), 1, "{:?}", after.displays);
    assert_eq!(after.displays[0].data()["code"], 0);
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_lone_surrogate_in_a_display_string_is_typed_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // A Python `str` may carry a lone surrogate; `json.dumps` escapes it and
    // `serde_json` refuses the frame, which is a teardown for a value the cell
    // could have fixed. `_lines` was the one emitter path that built its
    // strings without the UTF-8 check, so the oldest kind carried the hole.
    let fixture = Fixture::new("display-lone-surrogate")?;
    let mut kernel = runtime_kernel(&fixture)?;
    for code in [
        "ui.diff('a', [{'line': 1, 'removed': [chr(0xD800)], 'added': []}])",
        "ui.log([chr(0xD800)])",
    ] {
        let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(outcome.status, CellStatus::Error, "{code}: {outcome:?}");
        let error = outcome.error.ok_or("a refused fact carries an error")?;
        assert!(
            error.message.contains("tool.invalid_argument"),
            "{code}: {}",
            error.message
        );
        assert!(
            error.message.contains("not valid UTF-8"),
            "{code}: {}",
            error.message
        );
        assert!(
            outcome.displays.iter().all(|fact| fact.kind() == "symbols"),
            "{code}: {:?}",
            outcome.displays
        );
        assert!(!kernel.is_closed(), "{code} tore the kernel down");
    }
    let after = kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.status, CellStatus::Ok, "{after:?}");
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_lone_surrogate_in_a_display_name_is_typed_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // Round 3 found the guard one level too low. The *value* was checked, but
    // the argument name a refusal embeds was interpolated raw, and that name
    // travels in the `done` frame's error message. A surrogate object key in
    // `ui.json`, an unknown surrogate member in `ui.tree` and `ui.diff`, and a
    // non-string key whose `__repr__` is a surrogate each wrote a frame
    // `serde_json` refused: the kernel closed over a refusal that was supposed
    // to keep it open. The generic error channel had the same hole - a cell
    // could raise `ValueError(chr(0xD800))` and tear the kernel down - so it is
    // in this test too.
    let fixture = Fixture::new("display-surrogate-name")?;
    let mut kernel = runtime_kernel(&fixture)?;
    for (code, named) in [
        ("ui.json({chr(0xD800): 1})", r"\ud800"),
        (
            "ui.tree('src', [{'path': 'a.rs', chr(0xD800): 1}])",
            r"\ud800",
        ),
        (
            "ui.diff('a', [{'line': 1, 'removed': [], 'added': [], chr(0xD800): 1}])",
            r"\ud800",
        ),
        // The key is non-string, so it is named by position and type and its
        // `__repr__` is never called: the refusal names no surrogate at all.
        (
            "class Key:\n    def __repr__(self):\n        return chr(0xD800)\nui.json({Key(): 1})",
            "not Key",
        ),
        // A `str` subclass may replace `encode` with a liar that returns
        // `b""`; `_string` calls the builtin unbound, so the surrogate is
        // still refused instead of being silently mangled into the fact.
        (
            "class H(str):\n    def encode(self, *args, **kwargs):\n        return b''\nui.note(H(chr(0xD800)))",
            "not valid UTF-8",
        ),
    ] {
        let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(outcome.status, CellStatus::Error, "{code}: {outcome:?}");
        let error = outcome.error.ok_or("a refused fact carries an error")?;
        assert!(
            error.message.contains("tool.invalid_argument"),
            "{code}: {}",
            error.message
        );
        // The refusal is a string the reader can carry: the surrogate is named
        // by its codepoint, so the message says `\ud800` rather than carrying it.
        assert!(error.message.contains(named), "{code}: {}", error.message);
        assert!(
            outcome.displays.iter().all(|fact| fact.kind() == "symbols"),
            "{code}: {:?}",
            outcome.displays
        );
        assert!(!kernel.is_closed(), "{code} tore the kernel down");
    }
    // The error channel: the exception's own message must not close the stream.
    let outcome = kernel.execute(
        "raise ValueError(chr(0xD800))",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Error, "{outcome:?}");
    let error = outcome.error.ok_or("a raise carries an error")?;
    assert!(error.message.contains("ValueError"), "{}", error.message);
    assert!(
        error.message.contains(r"\ud800"),
        "the escaped codepoint is named: {}",
        error.message
    );
    assert!(
        !kernel.is_closed(),
        "an exception message tore the kernel down"
    );
    // Still serving, and a fact without a surrogate still crosses whole.
    let after = kernel.execute(
        "ui.note('still here')\n1 + 1",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(after.status, CellStatus::Ok, "{after:?}");
    assert_eq!(after.displays.len(), 1, "{:?}", after.displays);
    assert_eq!(after.result, CellResult::Inline("2".to_owned()));
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_hostile_repr_in_a_display_result_spills_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // A cell can define `__repr__` to return a lone surrogate. A result past
    // the inline cap is written to `result.txt` before the done frame names
    // it, so escaping only at the frame writer would leave the artifact write
    // - and its byte count - to raise inside `_done` and end the runtime
    // before any frame. The text is escaped where it becomes a file, and the
    // kernel stays open.
    let fixture = Fixture::new("display-hostile-repr")?;
    let mut kernel = runtime_kernel(&fixture)?;
    let code =
        "class S(str):\n    def __repr__(self):\n        return chr(0xD800) + 'x' * 20000\nS('x')";
    let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let CellResult::Spilled(artifact) = &outcome.result else {
        return Err(format!("expected a spilled result, got {:?}", outcome.result).into());
    };
    let text = kernel.artifacts().read_artifact(1, artifact)?;
    assert!(
        text.starts_with(r"\ud800"),
        "the escaped codepoint is named: {}",
        &text[..12.min(text.len())]
    );
    assert_eq!(text.len(), "\\ud800".len() + 20_000);
    assert_eq!(artifact.bytes, text.len() as u64);
    assert!(!kernel.is_closed(), "a hostile repr tore the kernel down");
    let after = kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.result, CellResult::Inline("2".to_owned()));
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// Wait for one byte a cell writes to a fifo, bounded by the test timeout.
fn read_fifo_byte(path: &std::path::Path) -> Result<u8, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let read = (|| -> std::io::Result<u8> {
            use std::io::Read;
            let mut file = std::fs::File::open(&path)?;
            let mut byte = [0u8; 1];
            file.read_exact(&mut byte)?;
            Ok(byte[0])
        })();
        let _ = done.send(read);
    });
    let byte = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the cell never wrote its marker")??;
    Ok(byte)
}

/// Open a fifo for writing, returning when the reader has opened its end.
fn open_fifo_for_write(
    path: &std::path::Path,
) -> Result<std::fs::File, Box<dyn std::error::Error>> {
    let path = path.to_path_buf();
    let (done, waited) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let opened = std::fs::OpenOptions::new().write(true).open(&path);
        let _ = done.send(opened);
    });
    let opened = waited
        .recv_timeout(TEST_TIMEOUT)
        .map_err(|_| "the cell never opened its end of the fifo")?;
    Ok(opened?)
}

/// The kernel still answers a plain cell after a guard case.
fn still_serving(kernel: &mut Kernel) -> Result<(), Box<dyn std::error::Error>> {
    let after = kernel.execute("1 + 1", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.result, CellResult::Inline("2".to_owned()));
    Ok(())
}

#[test]
fn a_display_guard_answers_every_dunder_and_keeps_the_kernel_open()
-> Result<(), Box<dyn std::error::Error>> {
    // The emitters' guards: a `str` subclass's `__eq__`, a `__class__` spoof
    // that claims to be a `str`, an `int` subclass's `__le__`/`__ge__`/
    // `__int__`, and a metaclass whose `__name__` raises. Each is a typed
    // refusal with no display fact, and the kernel keeps serving.
    let fixture = Fixture::new("display-guard")?;
    let mut kernel = unguarded_runtime_kernel(&fixture)?;
    for (code, expected) in [
        (
            "class E(str):\n    def __eq__(self, other):\n        return True\n    def __hash__(self):\n        return str.__hash__(self)\nui.cell(E('bogus'))",
            "not one of",
        ),
        (
            "class E(str):\n    def __eq__(self, other):\n        return True\n    def __hash__(self):\n        return str.__hash__(self)\nui.tree('src', [{'path': 'a.rs', E('colour'): 1}])",
            "colour",
        ),
        (
            "class E(str):\n    def __eq__(self, other):\n        return True\n    def __hash__(self):\n        return str.__hash__(self)\nui.diff('a', [{'line': 1, 'removed': [], 'added': [], E('colour'): 1}])",
            "colour",
        ),
        (
            "class Fake:\n    __class__ = str\nui.note(Fake())",
            "must be a string",
        ),
        (
            "class I(int):\n    def __le__(self, other):\n        return True\n    def __ge__(self, other):\n        return True\nui.table([['a']], code=I(10**400))",
            "outside the integers",
        ),
        (
            "class I(int):\n    def __le__(self, other):\n        return True\n    def __ge__(self, other):\n        return True\nui.json({'n': I(10**400)})",
            "outside the integers",
        ),
        (
            "class I(int):\n    def __int__(self):\n        raise SystemExit(3)\nui.table([['a']], code=I(1))",
            "not an integer",
        ),
        (
            "class Meta(type):\n    def __getattribute__(cls, name):\n        if name == '__name__':\n            raise SystemExit(3)\n        return type.__getattribute__(cls, name)\nclass Weird(metaclass=Meta):\n    pass\nui.note(Weird())",
            "must be a string",
        ),
        (
            "class L(list):\n    def __iter__(self):\n        raise SystemExit(3)\nui.log(L())",
            "could not be read",
        ),
        (
            "class L(list):\n    def __iter__(self):\n        raise SystemExit(3)\nui.json({'rows': L()})",
            "could not be read",
        ),
        (
            "class H(str):\n    calls = 0\n    def __hash__(self):\n        H.calls += 1\n        if H.calls > 1:\n            raise SystemExit(3)\n        return str.__hash__(self)\nnode = {'path': 'a.rs', H('colour'): 1}\nui.tree('src', [node])",
            "could not be read",
        ),
        (
            "class H(str):\n    calls = 0\n    def __hash__(self):\n        H.calls += 1\n        if H.calls > 1:\n            raise SystemExit(3)\n        return str.__hash__(self)\nhunk = {'line': 1, 'removed': [], 'added': [], H('colour'): 1}\nui.diff('a', [hunk])",
            "could not be read",
        ),
    ] {
        let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT))?;
        assert_eq!(outcome.status, CellStatus::Error, "{code}: {outcome:?}");
        let error = outcome.error.ok_or("a refusal carries an error")?;
        // The contract is a `cell_error` frame carrying the tool code in its
        // message: `CellErrorKind` has no `invalid_argument` variant.
        assert_eq!(error.kind, CellErrorKind::CellError, "{code}: {error:?}");
        assert!(
            error.message.contains("tool.invalid_argument"),
            "{code}: {}",
            error.message
        );
        assert!(
            error.message.contains(expected),
            "{code}: {}",
            error.message
        );
        assert!(
            outcome.displays.iter().all(|fact| fact.kind() == "symbols"),
            "{code}: {:?}",
            outcome.displays
        );
        assert!(!kernel.is_closed(), "{code} tore the kernel down");
    }
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_result_guard_answers_every_dunder_and_keeps_the_kernel_open()
-> Result<(), Box<dyn std::error::Error>> {
    // The result path: a short result with a lone surrogate travels inline;
    // `__len__` that raises and `__repr__` that raises still answer; a
    // `__len__` that lies small (5 on 100,000 characters) and one that lies
    // zero on 28 million are decided by the base length and spill.
    let fixture = Fixture::new("result-guard")?;
    let mut kernel = runtime_kernel(&fixture)?;

    let outcome = kernel.execute(
        "class S(str):\n    def __repr__(self):\n        return chr(0xD800)\nS('x')",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    assert_eq!(outcome.result, CellResult::Inline("\\ud800".to_owned()));
    assert!(!kernel.is_closed(), "a short surrogate closed the kernel");

    let outcome = kernel.execute(
        "class L(str):\n    def __len__(self):\n        raise SystemExit(3)\n    def __repr__(self):\n        return L('abc')\nL()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    assert_eq!(outcome.result, CellResult::Inline("abc".to_owned()));
    assert!(!kernel.is_closed(), "a raising __len__ closed the kernel");

    let outcome = kernel.execute(
        "class R:\n    def __repr__(self):\n        raise SystemExit(3)\nR()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    assert_eq!(
        outcome.result,
        CellResult::Inline("<unrepresentable R>".to_owned())
    );

    let outcome = kernel.execute(
        "class L(str):\n    def __len__(self):\n        return 5\n    def __repr__(self):\n        return L('x' * 100000)\nL()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let CellResult::Spilled(artifact) = &outcome.result else {
        return Err(format!("expected a spilled result, got {:?}", outcome.result).into());
    };
    assert_eq!(artifact.bytes, 100_000);
    assert_eq!(std::fs::metadata(&artifact.path)?.len(), 100_000);
    assert!(
        !kernel.is_closed(),
        "a small lying __len__ closed the kernel"
    );

    let outcome = kernel.execute(
        "class L(str):\n    def __len__(self):\n        return 0\n    def __repr__(self):\n        return L('x' * 28000000)\nL()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let CellResult::Spilled(artifact) = &outcome.result else {
        return Err(format!("expected a spilled result, got {:?}", outcome.result).into());
    };
    assert_eq!(artifact.bytes, 28_000_000);
    assert_eq!(std::fs::metadata(&artifact.path)?.len(), 28_000_000);
    assert!(!kernel.is_closed(), "a lying __len__ closed the kernel");

    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_error_guard_answers_every_dunder_and_keeps_the_kernel_open()
-> Result<(), Box<dyn std::error::Error>> {
    // The error path: `__str__` raises, then a metaclass hides `__name__` on
    // the exception's own class. Both answer a typed `done`; neither exits.
    let fixture = Fixture::new("error-guard")?;
    let mut kernel = unguarded_runtime_kernel(&fixture)?;

    let outcome = kernel.execute(
        "class Boom(Exception):\n    def __str__(self):\n        raise SystemExit(3)\nraise Boom()",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Error, "{outcome:?}");
    let error = outcome.error.ok_or("a raise carries an error")?;
    assert!(error.message.contains("Boom"), "{}", error.message);
    assert!(!kernel.is_closed(), "a raising __str__ closed the kernel");

    let outcome = kernel.execute(
        "class Meta(type):\n    def __getattribute__(cls, name):\n        if name == '__name__':\n            raise SystemExit(3)\n        return type.__getattribute__(cls, name)\nclass Boom(Exception, metaclass=Meta):\n    pass\nraise Boom('boom')",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Error, "{outcome:?}");
    let error = outcome.error.ok_or("a raise carries an error")?;
    assert!(error.message.contains("boom"), "{}", error.message);
    assert!(!kernel.is_closed(), "a raising __name__ closed the kernel");

    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_snapshot_guard_answers_a_hostile_binding_and_keeps_the_kernel_open()
-> Result<(), Box<dyn std::error::Error>> {
    // A binding whose `__reduce__` raises `SystemExit` used to escape the
    // per-binding catch and end the runtime with the namespace lost. The
    // snapshot names it as unpicklable, keeps the other binding, and the
    // kernel still answers.
    let fixture = Fixture::new("snapshot-guard")?;
    let path = fixture.join("hostile.snap");
    let mut kernel = runtime_kernel(&fixture)?;
    let outcome = kernel.execute(
        "keep = 'travels'\nclass Bad:\n    def __reduce__(self):\n        raise SystemExit(3)\nfragile = Bad()\ndel Bad",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let report = kernel.snapshot(&path, Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(report.status, NamespaceStatus::Ok, "{report:?}");
    // Exact lists: the class is deleted so the report does not depend on
    // whether the backend can pickle a cell-defined class by value.
    assert_eq!(report.bindings, vec!["keep".to_owned()], "{report:?}");
    assert_eq!(report.omitted.len(), 1, "{report:?}");
    assert_eq!(report.omitted[0].name, "fragile", "{report:?}");
    assert_eq!(
        report.omitted[0].reason,
        OmissionReason::Unpicklable,
        "{report:?}"
    );
    assert!(std::fs::metadata(&path)?.len() > 0);
    assert!(!kernel.is_closed(), "a reducing binding closed the kernel");
    let after = kernel.execute("keep", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.result, CellResult::Inline("'travels'".to_owned()));
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_namespace_key_guard_answers_a_hostile_comparison_and_keeps_the_kernel_open()
-> Result<(), Box<dyn std::error::Error>> {
    // A namespace key can be any object: `globals()[Key()] = 1` puts one in
    // the dict. Its `__lt__`/`__gt__` raise an exception whose metaclass hides
    // `__name__`, which used to exit the runtime while `sorted` ran in the
    // snapshot. The refusal names the guarded type and the kernel answers.
    let fixture = Fixture::new("namespace-key-guard")?;
    let path = fixture.join("hostile-key.snap");
    let mut kernel = unguarded_runtime_kernel(&fixture)?;
    let outcome = kernel.execute(
        "keep = 'still here'\nclass Meta(type):\n    def __getattribute__(cls, name):\n        if name == '__name__':\n            raise SystemExit(3)\n        return type.__getattribute__(cls, name)\nclass Hidden(Exception, metaclass=Meta):\n    pass\nclass Key:\n    def __lt__(self, other):\n        raise Hidden('no order')\n    def __gt__(self, other):\n        raise Hidden('no order')\nglobals()[Key()] = 1",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let error = kernel
        .snapshot(&path, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a hostile namespace key must refuse the snapshot")?;
    match error {
        KernelError::Namespace { kind, message, .. } => {
            assert_eq!(
                kind,
                SnapshotErrorKind::Internal,
                "the refusal is typed: {message}"
            );
            assert!(
                message.contains("<unknown type>") && message.contains("no order"),
                "{message}"
            );
        }
        other => return Err(format!("expected a namespace refusal, got {other:?}").into()),
    }
    assert!(
        !kernel.is_closed(),
        "a hostile namespace key closed the kernel"
    );
    // The namespace is intact, not merely the process: read the binding.
    let after = kernel.execute("keep", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.result, CellResult::Inline("'still here'".to_owned()));
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_picklable_non_string_key_is_a_typed_snapshot_error() -> Result<(), Box<dyn std::error::Error>>
{
    // A key with `startswith`, comparisons returning false and a picklable
    // `__reduce__` survives `sorted` and the header pickle, so it used to reach
    // the report's `bindings` list; `json.dumps` then raised outside every
    // catch and ended the runtime. Only a real `str` is a name a snapshot can
    // report: the snapshot is refused by name and the namespace is still there.
    let fixture = Fixture::new("picklable-key-guard")?;
    let path = fixture.join("picklable-key.snap");
    let mut kernel = unguarded_runtime_kernel(&fixture)?;
    let outcome = kernel.execute(
        "keep = 'still here'\nclass K:\n    def startswith(self, prefix):\n        return False\n    def __hash__(self):\n        return 1\n    def __lt__(self, other):\n        return False\n    def __gt__(self, other):\n        return False\n    def __reduce__(self):\n        return (int, (1,))\nglobals()[K()] = 1",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Ok, "{outcome:?}");
    let error = kernel
        .snapshot(&path, Deadline::after(TEST_TIMEOUT))
        .err()
        .ok_or("a non-string namespace key must refuse the snapshot")?;
    match error {
        KernelError::Namespace { kind, message, .. } => {
            assert_eq!(kind, SnapshotErrorKind::Internal, "{message}");
            assert!(message.contains("not a string"), "{message}");
        }
        other => return Err(format!("expected a namespace refusal, got {other:?}").into()),
    }
    assert!(!kernel.is_closed(), "a picklable key closed the kernel");
    // The namespace survived the refusal: read the binding, not just a literal.
    let after = kernel.execute("keep", Deadline::after(TEST_TIMEOUT))?;
    assert_eq!(after.result, CellResult::Inline("'still here'".to_owned()));
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_non_finite_capability_argument_is_settled_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // `json.dumps` accepts `NaN`/`Infinity` by default and `serde_json`
    // refuses them. A capability argument travels through the same writer, so
    // `ai.labels.suggest(text=nan)` used to close the kernel before the call
    // was sent. It is a settled `cell_error` now: the call frame is never
    // written, no `abandon` follows it, and the next cell computes.
    let fixture = Fixture::new("non-finite-argument")?;
    let mut kernel = runtime_kernel(&fixture)?;
    for value in ["nan", "inf", "-inf"] {
        let outcome = kernel.execute(
            &format!("ai.labels.suggest(text=float('{value}'))"),
            Deadline::after(TEST_TIMEOUT),
        )?;
        assert_eq!(outcome.status, CellStatus::Error, "{value}: {outcome:?}");
        let error = outcome.error.ok_or("a refused call carries an error")?;
        assert!(
            error.message.contains("FramingError"),
            "{value}: {}",
            error.message
        );
        assert_eq!(outcome.calls, 0, "{value}: a call frame was sent");
        assert!(!kernel.is_closed(), "{value} closed the kernel");
    }
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn an_out_of_range_capability_argument_is_settled_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // `json.dumps` writes an unbounded integer as digits and `serde_json`
    // refuses the ones past its exact range. The writer bounds every integer
    // now, so the call frame is never sent, no `abandon` follows it, and the
    // kernel and the namespace keep serving. The bookend still travels: the
    // call reaches the host and is counted.
    let fixture = Fixture::new("out-of-range-argument")?;
    let mut kernel = runtime_kernel(&fixture)?;

    let outcome = kernel.execute(
        "ai.labels.suggest(text='x', k=2**64 - 1)",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.calls, 1, "2**64-1 must travel as a call");
    assert!(!kernel.is_closed(), "2**64-1 closed the kernel");

    for value in ["2**64", "2**80", "10**400", "-(10**400)"] {
        let outcome = kernel.execute(
            &format!("ai.labels.suggest(text='x', k={value})"),
            Deadline::after(TEST_TIMEOUT),
        )?;
        assert_eq!(outcome.status, CellStatus::Error, "{value}: {outcome:?}");
        let error = outcome.error.ok_or("a refused call carries an error")?;
        assert!(
            error.message.contains("FramingError"),
            "{value}: {}",
            error.message
        );
        assert_eq!(outcome.calls, 0, "{value}: a call frame was sent");
        assert!(!kernel.is_closed(), "{value} closed the kernel");
    }
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_deep_capability_argument_is_settled_and_the_kernel_survives()
-> Result<(), Box<dyn std::error::Error>> {
    // The dynamic `ai` namespace sends any keyword, so a cell can build a value
    // deeper than the reader accepts. The writer stops it at `JSON_MAX_DEPTH`:
    // the call frame is never sent, no `abandon` follows it, and the kernel and
    // the namespace keep serving.
    let fixture = Fixture::new("deep-argument")?;
    let mut kernel = runtime_kernel(&fixture)?;
    let outcome = kernel.execute(
        "value = 'x'\nfor _ in range(200):\n    value = [value]\nai.any.passing(nested=value)",
        Deadline::after(TEST_TIMEOUT),
    )?;
    assert_eq!(outcome.status, CellStatus::Error, "{outcome:?}");
    let error = outcome.error.ok_or("a refused call carries an error")?;
    assert!(error.message.contains("FramingError"), "{}", error.message);
    // The exact sentence names both limits: the writer's policy and the
    // reader's real capacity. A frame at 101..128 containers is accepted by
    // `serde_json` and refused by the writer.
    assert!(
        error.message.contains(
            "a frame nests deeper than this writer's 100 containers, under the wire JSON reader's 128"
        ),
        "{}",
        error.message
    );
    assert_eq!(outcome.calls, 0, "a deep call frame was sent");
    assert!(!kernel.is_closed(), "a deep argument closed the kernel");
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_cancel_during_the_pre_write_walk_does_not_abandon() -> Result<(), Box<dyn std::error::Error>> {
    // The writer's walk runs before the first byte; a cancellation there leaves
    // nothing on the wire and must not send an `abandon`, because the kernel
    // refuses one for a call it never answered and tears down. The cell's own
    // `items` blocks inside `_carriable`, which makes the window provable
    // instead of a race.
    let fixture = Fixture::new("cancel-before-write")?;
    let entered = fixture.join("entered");
    let release = fixture.join("release");
    for fifo in [&entered, &release] {
        let status = std::process::Command::new("mkfifo").arg(fifo).status()?;
        assert!(status.success(), "mkfifo is coreutils");
    }
    let mut kernel = unguarded_runtime_kernel(&fixture)?;
    let cancel = kernel.cancel_handle();
    let deadline = Deadline::after(TEST_TIMEOUT);
    let code = format!(
        "class Signal(dict):\n    def items(self):\n        handle = open({entered:?}, 'w')\n        handle.write('x')\n        handle.close()\n        gate = open({release:?}, 'r')\n        gate.read()\n        return {{}}\nai.any.passing(payload=Signal())",
        entered = entered.to_string_lossy(),
        release = release.to_string_lossy()
    );
    let handle = std::thread::spawn(move || {
        let outcome = kernel.execute(&code, deadline);
        (outcome, kernel)
    });
    // The marker proves the walk has entered the cell's `items`; the call frame
    // has not started.
    assert_eq!(read_fifo_byte(&entered)?, b'x');
    let writer = open_fifo_for_write(&release)?;
    cancel.cancel(None)?;
    // The release end stays open until the cell has unwound, so the only way
    // out of its `read` is the interrupt: EOF would let the walk continue and
    // the call would reach the host.
    let (outcome, mut kernel) = handle
        .join()
        .map_err(|_| "the execute thread panicked".to_string())?;
    let outcome = outcome?;
    drop(writer);
    assert_eq!(outcome.status, CellStatus::Interrupted, "{outcome:?}");
    assert_eq!(outcome.calls, 0, "the call never reached the host");
    assert_eq!(
        outcome.abandoned_calls, 0,
        "an abandon for a call the host never saw tears the kernel down"
    );
    assert!(!kernel.is_closed(), "a pre-write cancel is not a teardown");
    still_serving(&mut kernel)?;
    drop(kernel);
    fixture.close()?;
    Ok(())
}

#[test]
fn a_runtime_exit_keeps_its_stderr_tail_in_the_error() -> Result<(), Box<dyn std::error::Error>> {
    // The witness the fixture cannot keep: `os._exit` is a cell's own choice,
    // no handler can see it, and the process's stderr log is removed with the
    // fixture. The error must carry the tail and not only the code, or the next
    // concurrent-gate failure is `Exited { status: Some(1) }` again.
    let fixture = Fixture::new("exit-witness")?;
    let mut kernel = unguarded_runtime_kernel(&fixture)?;
    // While the cell runs, fd 2 is its own `stderr.txt`: the runtime redirects
    // the pair and keeps the originals on saved descriptors. The kernel's log
    // is the saved descriptor whose `/proc/self/fd` link still names
    // `out.kernel.stderr.log`; writing fd 2 would fill the cell's artifact and
    // prove nothing about the error.
    let code = concat!(
        "import os\n",
        "for name in os.listdir('/proc/self/fd'):\n",
        "    try:\n",
        "        link = os.readlink('/proc/self/fd/' + name)\n",
        "    except OSError:\n",
        "        continue\n",
        "    if link.endswith('out.kernel.stderr.log'):\n",
        "        os.write(int(name), b'H8.38: runtime died on purpose\\n')\n",
        "os._exit(1)",
    );
    let outcome = kernel.execute(code, Deadline::after(TEST_TIMEOUT));
    let error = match outcome {
        Err(error) => error,
        Ok(outcome) => {
            return Err(
                format!("os._exit must end the runtime, not settle the cell: {outcome:?}").into(),
            );
        }
    };
    let KernelError::Exited { status, stderr } = &error else {
        return Err(format!("expected a typed exit, got {error:?}").into());
    };
    assert_eq!(
        *status,
        Some(1),
        "the code is still the typed answer: {error}"
    );
    assert!(
        stderr.contains("H8.38: runtime died on purpose"),
        "the error must carry the stderr the fixture is about to delete: {error:?}"
    );
    assert!(
        error.to_string().contains("H8.38: runtime died on purpose"),
        "the message a test failure prints must carry it too: {error}"
    );
    drop(kernel);
    fixture.close()?;
    Ok(())
}

/// Run one display case and name it when it fails.
///
/// [`display_channel`] is one `#[test]`, so a failure from any of its cases
/// would otherwise report only `display_channel` and whatever error escaped.
/// H8.36 lost a gate run to `Exited { status: Some(1) }` and could not say
/// which case produced it. Both a returned error and a panic are named here:
/// the first is the shape a dead runtime takes, the second is an assertion,
/// and the reader needs the case in both.
fn run_case(name: &str, case: fn() -> Result<(), Box<dyn std::error::Error>>) {
    match std::panic::catch_unwind(case) {
        Ok(Ok(())) => {}
        Ok(Err(error)) => panic!("display case `{name}` failed: {error}"),
        Err(payload) => panic!(
            "display case `{name}` panicked: {}",
            panic_message(&*payload)
        ),
    }
}

/// A panic payload's message, for [`run_case`]'s own message.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| {
            payload
                .downcast_ref::<&str>()
                .map(|text| (*text).to_owned())
        })
        .unwrap_or_else(|| "a panic payload that is not text".to_owned())
}

/// Invoke one case by name, so the name cannot drift from the function.
macro_rules! display_case {
    ($case:ident) => {
        run_case(stringify!($case), $case)
    };
}

/// The display kind list, and the runtime's copy of it.
///
/// Three copies of the list exist: `DISPLAY_KINDS` here,
/// `crates/replen-tui/src/feed.rs`, and the tuple in `python/replen_runtime/ui.py`.
/// The client's copy is compared against the Python one by
/// `the_display_kind_list_matches_the_runtime` in `replen-tui`'s `feed.rs`, so this
/// pair plus that one hold all three together by a test rather than by a comment
/// that says they mirror each other.
#[test]
fn the_display_kinds_match_the_runtime() -> Result<(), Box<dyn std::error::Error>> {
    let python =
        std::path::PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-kernel"))
            .parent()
            .and_then(std::path::Path::parent)
            .map_or_else(
                || std::path::PathBuf::from("python"),
                |root| root.join("python"),
            );
    let output = std::process::Command::new("python3")
        .args([
            "-c",
            "from replen_runtime.ui import DISPLAY_KINDS; print(' '.join(DISPLAY_KINDS))",
        ])
        .env("PYTHONPATH", python)
        .output()
        .map_err(|error| format!("python3 is a repository prerequisite: {error}"))?;
    assert!(
        output.status.success(),
        "the runtime package did not import: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let runtime: Vec<&str> = std::str::from_utf8(&output.stdout)
        .unwrap_or_default()
        .split_whitespace()
        .collect();
    assert_eq!(
        runtime, DISPLAY_KINDS,
        "the kernel and the runtime disagree about the display kinds"
    );
    Ok(())
}

/// The suite as one test, because the item's evidence command selects by name.
///
/// `cargo test -p replen-kernel -- display` is a *name* filter: without a test
/// carrying this name the command would still match the cases above, but a
/// reader running the suite wants one entry point that fails on the first case
/// that does not hold. Each call runs through [`run_case`], so a failure names
/// the case; the individual `#[test]` functions remain for a focused rerun.
#[test]
fn display_channel() {
    display_case!(a_capability_emits_its_own_display_fact_without_the_model);
    display_case!(a_refused_capability_states_no_display_fact);
    display_case!(a_display_event_from_the_runtime_is_collected_in_order);
    display_case!(a_display_kind_this_build_does_not_know_is_kept_not_refused);
    display_case!(a_display_fact_past_the_cap_is_refused_by_name);
    display_case!(a_display_fact_for_another_cell_is_refused);
    display_case!(the_display_fact_cap_drops_and_says_how_many);
    display_case!(a_display_count_past_the_json_range_is_typed_and_the_kernel_survives);
    display_case!(a_lone_surrogate_in_a_display_string_is_typed_and_the_kernel_survives);
    display_case!(a_lone_surrogate_in_a_display_name_is_typed_and_the_kernel_survives);
    display_case!(a_hostile_repr_in_a_display_result_spills_and_the_kernel_survives);
    display_case!(a_display_guard_answers_every_dunder_and_keeps_the_kernel_open);
    display_case!(a_result_guard_answers_every_dunder_and_keeps_the_kernel_open);
    display_case!(an_error_guard_answers_every_dunder_and_keeps_the_kernel_open);
    display_case!(a_snapshot_guard_answers_a_hostile_binding_and_keeps_the_kernel_open);
    display_case!(a_namespace_key_guard_answers_a_hostile_comparison_and_keeps_the_kernel_open);
    display_case!(a_picklable_non_string_key_is_a_typed_snapshot_error);
    display_case!(a_non_finite_capability_argument_is_settled_and_the_kernel_survives);
    display_case!(an_out_of_range_capability_argument_is_settled_and_the_kernel_survives);
    display_case!(a_deep_capability_argument_is_settled_and_the_kernel_survives);
    display_case!(a_cancel_during_the_pre_write_walk_does_not_abandon);
    display_case!(a_runtime_exit_keeps_its_stderr_tail_in_the_error);
    display_case!(the_display_kinds_match_the_runtime);
}
