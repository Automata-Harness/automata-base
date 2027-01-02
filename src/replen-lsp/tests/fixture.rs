//! The crate against a fixture LSP server, with no real language server.
//!
//! Every test writes its server and workspace under `/tmp/opencode` (through
//! `replen_base::replen_testkit::TempDir`) so the checkout never carries a fixture a scan could
//! find. The server speaks real `Content-Length` framing and real LSP methods;
//! only its answers are fixed.

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};

use replen_base::replen_bridge::Bridge;
use replen_base::replen_kernel::capability::{CallCancels, CallContext};
use replen_base::replen_kernel::deadline::Deadline;
use replen_base::replen_kernel::protocol::{CallEvent, CallId, CellId};
use replen_base::replen_lsp::{
    ConfiguredServer, Lsp, ProposalState, SessionConfig, mcp, proposals_file, tools,
};

use support::TestResult;

fn position(file: &str) -> replen_base::replen_lsp::PositionRequest<'_> {
    replen_base::replen_lsp::PositionRequest {
        file: Path::new(file),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    }
}

#[test]
fn a_workspace_entry_is_refused_until_the_trust_record_accepts_it() -> TestResult {
    let (root, _) = support::workspace("lsp-trust")?;
    let script = support::install_server(root.path())?;
    let args = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-trust-record")?;
    let trust = record.path().join("trust.toml");
    let client = support::client(root.path(), &trust)?;

    let selection = client.select("fixture", None)?;
    assert!(selection.chosen.is_none(), "nothing runs before acceptance");
    assert_eq!(selection.candidates.len(), 1);
    assert_eq!(selection.candidates[0].status, "refused");
    assert!(
        selection.candidates[0].reason.contains("trust"),
        "the reason names the gate: {}",
        selection.candidates[0].reason
    );
    let refused = client
        .definition(&position("hello.fixture"))
        .err()
        .ok_or("an untrusted server must not run")?;
    assert_eq!(refused.code(), "lsp-trust-refused");
    assert_eq!(
        refused.details()["artifact"],
        json!(format!(
            "lsp:fixture@{}",
            replen_base::replen_lsp::workspace_file()
        ))
    );
    assert!(
        refused.to_string().contains("replen trust accept"),
        "the refusal names the accept command: {refused}"
    );

    support::accept(root.path(), &trust, "fixture")?;
    let selection = client.select("fixture", None)?;
    assert_eq!(
        selection
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("fixture")
    );
    assert_eq!(
        selection.candidates[0].status, "chosen",
        "the accepted entry is the default"
    );
    assert_eq!(
        client.server_status(Some("fixture"))?["sessions"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "status reports the registry and starts no server"
    );
    let answer = client.definition(&position("hello.fixture"))?;
    assert_eq!(answer["server"], json!("fixture"));
    assert_eq!(answer["locations"][0]["path"], json!("hello.fixture"));
    assert_eq!(answer["locations"][0]["line"], json!(1));
    assert_eq!(answer["locations"][0]["character"], json!(1));
    assert_eq!(answer["locations"][0]["end_line"], json!(1));
    assert_eq!(answer["locations"][0]["end_character"], json!(6));
    assert_eq!(
        client.server_status(Some("fixture"))?["sessions"]
            .as_array()
            .map(Vec::len),
        Some(1),
        "the first request created the one session"
    );
    Ok(())
}

#[test]
fn diagnostics_are_the_servers_publications_settled_and_one_based() -> TestResult {
    let (root, _) = support::workspace("lsp-diagnostics")?;
    let script = support::install_server(root.path())?;
    let args = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-diagnostics-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = support::client(root.path(), &trust)?;

    let request = replen_base::replen_lsp::DocumentRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        server: None,
    };
    let answer = client.diagnostics(&request)?;
    assert_eq!(answer["settled"], json!(true));
    assert_eq!(answer["diagnostics"].as_array().map(Vec::len), Some(1));
    let diagnostic = &answer["diagnostics"][0];
    assert_eq!(diagnostic["severity"], json!("error"));
    assert_eq!(diagnostic["range"]["line"], json!(1));
    assert_eq!(diagnostic["range"]["character"], json!(3));
    assert_eq!(diagnostic["range"]["end_character"], json!(6));
    assert_eq!(diagnostic["source"], json!("fixture"));
    assert_eq!(diagnostic["path"], json!("hello.fixture"));

    // The second call is served from the publication already received, because
    // the file did not move; a cached answer still says it is settled.
    let again = client.diagnostics(&request)?;
    assert_eq!(again["settled"], json!(true));
    assert_eq!(again["cached"], json!(true));
    Ok(())
}

#[test]
fn two_servers_for_one_language_and_the_explicit_one_is_reachable() -> TestResult {
    let (root, _) = support::workspace("lsp-two")?;
    let script = support::install_server(root.path())?;
    let a = support::arguments(&script, 5);
    let b = support::arguments(&script, 7);
    support::write_config(
        root.path(),
        &[
            ("fixture-a", "python3", &a, &["fixture"], 20),
            ("fixture-b", "python3", &b, &["fixture"], 10),
        ],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-two-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture-a")?;
    support::accept(root.path(), &trust, "fixture-b")?;
    let client = support::client(root.path(), &trust)?;

    let selection = client.select("fixture", None)?;
    assert_eq!(
        selection
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("fixture-a"),
        "the higher priority in the workspace layer is the default"
    );
    let loser = selection
        .candidates
        .iter()
        .find(|candidate| candidate.name == "fixture-b")
        .ok_or("both entries survive")?;
    assert_eq!(loser.status, "eligible");
    assert!(
        loser.reason.contains("fixture-a"),
        "the loser names the winner: {}",
        loser.reason
    );
    let source = selection.chosen.as_ref().map(|entry| entry.layer.as_str());
    assert_eq!(source, Some("workspace"));

    let default = client.definition(&position("hello.fixture"))?;
    assert_eq!(default["server"], json!("fixture-a"));
    assert_eq!(default["locations"][0]["end_character"], json!(6));

    let explicit = replen_base::replen_lsp::PositionRequest {
        server: Some("fixture-b"),
        ..position("hello.fixture")
    };
    let answer = client.definition(&explicit)?;
    assert_eq!(answer["server"], json!("fixture-b"));
    assert_eq!(
        answer["locations"][0]["end_character"],
        json!(8),
        "the other server answered, not the default"
    );
    Ok(())
}

#[test]
fn with_no_configuration_the_probe_picks_the_installed_candidate() -> TestResult {
    let (root, _) = support::workspace("lsp-probe")?;
    std::fs::write(
        root.join("pyproject.toml"),
        "[project]\nname = \"fixture\"\n",
    )?;
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin)?;
    let server = bin.join("pyright-langserver");
    std::fs::write(&server, "#!/bin/sh\nexit 0\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&server)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&server, permissions)?;
    }
    let record = replen_base::replen_testkit::TempDir::new("lsp-probe-record")?;
    let trust = record.path().join("trust.toml");
    let client = Lsp::open(root.path())?
        .with_trust_path(&trust)
        .with_search_path(vec![bin])
        .with_config(support::config());

    let selection = client.select("python", None)?;
    assert_eq!(
        selection
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("pyright")
    );
    assert_eq!(
        selection.chosen.as_ref().map(|entry| entry.layer.as_str()),
        Some("builtin")
    );
    assert!(
        selection.reason().contains("pyproject.toml"),
        "the winning reason names the marker: {}",
        selection.reason()
    );
    let pylance = selection
        .candidates
        .iter()
        .find(|candidate| candidate.name == "pylance")
        .ok_or("the other Python server is named")?;
    assert_eq!(pylance.status, "lost");
    assert!(
        pylance.reason.contains("not on PATH"),
        "the losing reason is the command: {}",
        pylance.reason
    );
    Ok(())
}

#[test]
fn with_no_marker_and_no_command_the_refusal_names_every_candidate() -> TestResult {
    let (root, _) = support::workspace("lsp-no-server")?;
    let bin = root.join("bin");
    std::fs::create_dir_all(&bin)?;
    let server = bin.join("pyright-langserver");
    std::fs::write(&server, "#!/bin/sh\nexit 0\n")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut permissions = std::fs::metadata(&server)?.permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&server, permissions)?;
    }
    let record = replen_base::replen_testkit::TempDir::new("lsp-no-server-record")?;
    let trust = record.path().join("trust.toml");
    let client = Lsp::open(root.path())?
        .with_trust_path(&trust)
        .with_search_path(vec![bin])
        .with_config(support::config());

    let error = client
        .definition(&replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "python",
            line: 1,
            character: 1,
            server: None,
        })
        .err()
        .ok_or("no marker and no second command must refuse")?;
    assert_eq!(error.code(), "lsp-no-server");
    let candidates = error.details()["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert_eq!(candidates.len(), 2, "both Python candidates are named");
    assert!(
        candidates.iter().any(|candidate| {
            candidate["name"] == json!("pyright")
                && candidate["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("root markers"))
        }),
        "the installed server lost for a stated reason: {candidates:?}"
    );
    assert!(
        candidates.iter().any(|candidate| {
            candidate["name"] == json!("pylance")
                && candidate["reason"]
                    .as_str()
                    .is_some_and(|reason| reason.contains("not on PATH"))
        }),
        "the absent server lost for its own reason: {candidates:?}"
    );
    Ok(())
}

#[test]
fn the_global_layer_is_used_before_the_builtin_probe_and_needs_no_trust() -> TestResult {
    let (root, _) = support::workspace("lsp-global")?;
    let script = support::install_server(root.path())?;
    let global = replen_base::replen_testkit::TempDir::new("lsp-global-layer")?;
    let args = support::arguments(&script, 5);
    let text = format!(
        "[[server]]\nname = \"global-fixture\"\ncommand = \"python3\"\nargs = [\"{}\"]\n\
         languages = [\"fixture\"]\nroots = []\npriority = 50\n",
        script.display()
    );
    std::fs::write(global.path().join("lsp.toml"), text)?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-global-record")?;
    let trust = record.path().join("trust.toml");
    let client = Lsp::open(root.path())?
        .with_global_dir(global.path())
        .with_trust_path(&trust)
        .with_config(support::config());
    let selection = client.select("fixture", None)?;
    assert_eq!(
        selection
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("global-fixture")
    );
    assert_eq!(
        selection.chosen.as_ref().map(|entry| entry.layer.as_str()),
        Some("global")
    );
    let answer = client.definition(&position("hello.fixture"))?;
    assert_eq!(answer["server"], json!("global-fixture"));
    assert!(args.len() > 1);
    Ok(())
}

#[test]
fn a_proposal_is_recorded_and_accepted_and_still_needs_trust() -> TestResult {
    let (root, _) = support::workspace("lsp-proposal")?;
    let script = support::install_server(root.path())?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-proposal-record")?;
    let trust = record.path().join("trust.toml");
    let client = support::client(root.path(), &trust)?;
    let proposed = ConfiguredServer {
        name: "proposed".to_owned(),
        command: "python3".to_owned(),
        args: support::arguments(&script, 5),
        languages: vec!["fixture".to_owned()],
        roots: Vec::new(),
        initialization: None,
        priority: 10,
    };
    let proposal = client.propose("agent:test", proposed.clone())?;
    assert_eq!(proposal.state, ProposalState::Proposed);
    assert!(
        root.path().join(proposals_file()).is_file(),
        "the proposal is recorded with its source"
    );

    let accepted = client.accept_proposal("proposed")?;
    assert_eq!(accepted.state, ProposalState::Accepted);
    assert!(
        root.path()
            .join(replen_base::replen_lsp::workspace_file())
            .is_file(),
        "the entry was materialised"
    );
    let refused = client.select("fixture", None)?;
    assert!(
        refused.chosen.is_none(),
        "an accepted proposal still needs trust"
    );
    assert_eq!(refused.candidates[0].status, "refused");

    support::accept(root.path(), &trust, "proposed")?;
    let trusted = client.select("fixture", None)?;
    assert_eq!(
        trusted
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("proposed")
    );

    let missing = ConfiguredServer {
        name: "missing".to_owned(),
        command: "replen-lsp-server-that-does-not-exist".to_owned(),
        args: Vec::new(),
        languages: vec!["other".to_owned()],
        roots: Vec::new(),
        initialization: None,
        priority: 10,
    };
    let error = client
        .propose("agent:test", missing)
        .err()
        .ok_or("an absent command is a refusal")?;
    assert_eq!(error.code(), "lsp-missing-tool");
    assert!(
        error.to_string().contains("[[server]]"),
        "the refusal names the entry that can be added: {error}"
    );
    let proposals = client.proposals()?;
    let missing = proposals
        .iter()
        .find(|proposal| proposal.name == "missing")
        .ok_or("the refused proposal is recorded")?;
    assert_eq!(missing.state, ProposalState::MissingTool);
    assert!(
        missing
            .reason
            .as_deref()
            .is_some_and(|reason| reason.contains("not on PATH"))
    );
    let status = client.server_status(Some("other"))?;
    assert_eq!(status["proposals"].as_array().map(Vec::len), Some(2));
    assert_eq!(status["languages"][0]["chosen"], Value::Null);
    assert_eq!(proposed.name, "proposed");
    Ok(())
}

#[test]
fn a_dead_server_restarts_and_replays_its_open_documents() -> TestResult {
    let (root, _) = support::workspace("lsp-restart")?;
    let script = support::install_server(root.path())?;
    let marker = root.join("crash.marker");
    let log = root.join("server.log");
    let args = vec![
        script.display().to_string(),
        "--column".to_owned(),
        "5".to_owned(),
        "--crash-on".to_owned(),
        "textDocument/definition".to_owned(),
        "--crash-marker".to_owned(),
        marker.display().to_string(),
        "--log".to_owned(),
        log.display().to_string(),
    ];
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-restart-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = support::client(root.path(), &trust)?;

    let definition = client.definition(&position("hello.fixture"))?;
    assert_eq!(definition["locations"][0]["line"], json!(1));

    // The server exited after the definition answer. The next request finds a
    // dead transport, restarts the same entry and replays the open document.
    let hover = client.hover(&position("hello.fixture"))?;
    assert_eq!(hover["server"], json!("fixture"));
    let contents = hover["contents"]["value"]
        .as_str()
        .ok_or("hover contents")?;
    assert!(
        contents.starts_with("fixture hover: ") && contents != "fixture hover: 0",
        "the restarted server had the replayed document: {contents}"
    );
    assert!(
        hover["fallbacks"]
            .as_array()
            .is_some_and(|fallbacks| !fallbacks.is_empty()),
        "the restart is reported: {}",
        hover["fallbacks"]
    );
    let methods = std::fs::read_to_string(&log)?;
    let opens = methods
        .lines()
        .filter(|line| *line == "textDocument/didOpen")
        .count();
    assert_eq!(
        opens, 2,
        "the document was opened again after the restart:\n{methods}"
    );
    let status = client.server_status(Some("fixture"))?;
    assert_eq!(status["sessions"][0]["restarts"], json!(1));
    Ok(())
}

#[test]
fn a_server_that_never_stays_up_is_a_failed_candidate_not_a_loop() -> TestResult {
    let (root, _) = support::workspace("lsp-restart-bound")?;
    let script = support::install_server(root.path())?;
    let marker = root.join("crash.marker");
    let args = vec![
        script.display().to_string(),
        "--column".to_owned(),
        "5".to_owned(),
        "--crash-always".to_owned(),
        "textDocument/hover".to_owned(),
        "--crash-marker".to_owned(),
        marker.display().to_string(),
    ];
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-restart-bound-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = Lsp::open(root.path())?
        .with_trust_path(&trust)
        .with_config(SessionConfig {
            request_timeout: Duration::from_secs(10),
            startup_timeout: Duration::from_secs(10),
            diagnostics_settle: Duration::from_secs(2),
            max_restarts: 0,
            idle: Duration::from_secs(3600),
        });

    // The first definition works, then the server exits after answering it.
    assert_eq!(
        client.definition(&position("hello.fixture"))?["locations"][0]["line"],
        json!(1)
    );
    let error = client
        .hover(&position("hello.fixture"))
        .err()
        .ok_or("a server over its restart bound must refuse")?;
    assert_eq!(error.code(), "lsp-no-server");
    let candidates = error.details()["candidates"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    assert!(
        candidates.iter().any(|candidate| candidate["reason"]
            .as_str()
            .is_some_and(|reason| reason.contains("bound"))),
        "the refusal names the bound: {candidates:?}"
    );
    let status = client.server_status(Some("fixture"))?;
    assert!(
        status["fallbacks"]["fixture"]
            .as_array()
            .is_some_and(|fallbacks| !fallbacks.is_empty()),
        "status keeps the failed attempt: {}",
        status["fallbacks"]
    );
    Ok(())
}

#[test]
fn an_idle_session_is_reaped_on_the_next_use_and_a_fresh_one_starts() -> TestResult {
    let (root, _) = support::workspace("lsp-idle")?;
    let script = support::install_server(root.path())?;
    let args = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-idle-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = support::client(root.path(), &trust)?;

    client.definition(&position("hello.fixture"))?;
    assert_eq!(
        client.server_status(Some("fixture"))?["sessions"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    client.reap_idle(Duration::ZERO);
    assert_eq!(
        client.server_status(Some("fixture"))?["sessions"]
            .as_array()
            .map(Vec::len),
        Some(0),
        "the idle reaper stopped the session"
    );
    let answer = client.definition(&position("hello.fixture"))?;
    assert_eq!(
        answer["locations"][0]["line"],
        json!(1),
        "a fresh session answers"
    );
    Ok(())
}

#[test]
fn the_mcp_adapter_carries_the_same_answer_and_refusal() -> TestResult {
    let (root, _) = support::workspace("lsp-mcp")?;
    let script = support::install_server(root.path())?;
    let args = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-mcp-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = Arc::new(support::client(root.path(), &trust)?);
    let mut bridge = Bridge::new()?;
    tools::declare(&mut bridge, &client)?;

    let cell = CellId::new("cell-lsp")?;
    let context = CallContext::new(
        cell.clone(),
        Deadline::after(Duration::from_secs(30)),
        Arc::new(CallCancels::new()),
    );
    let request = CallEvent {
        id: cell,
        call: CallId::new("call-lsp")?,
        capability: "lsp.definition".to_owned(),
        arguments: json!({
            "file": "hello.fixture",
            "line": 1,
            "character": 1,
            "language": "fixture",
        }),
        background: false,
    };
    let direct = client.definition(&position("hello.fixture"))?;
    let via_mcp = mcp::call(&mut bridge, &request, &context);
    assert_eq!(via_mcp["isError"], json!(false));
    assert_eq!(via_mcp["structuredContent"], direct);
    let listed = mcp::tools_list(&bridge);
    assert!(
        listed["tools"].as_array().is_some_and(|tools| tools
            .iter()
            .any(|tool| tool["name"] == json!("lsp.server_status"))),
        "server_status is an MCP tool"
    );

    let bad = CallEvent {
        id: CellId::new("cell-lsp-bad")?,
        call: CallId::new("call-lsp-bad")?,
        capability: "lsp.definition".to_owned(),
        arguments: json!({"file": "hello.fixture", "line": 1, "character": 1}),
        background: false,
    };
    let refused = mcp::call(&mut bridge, &bad, &context);
    assert_eq!(refused["isError"], json!(true));
    assert_eq!(
        refused["structuredContent"]["error"]["code"],
        json!("tool.invalid_argument")
    );
    Ok(())
}

#[test]
fn a_configured_entry_with_an_absent_command_is_missing_tool() -> TestResult {
    let (root, _) = support::workspace("lsp-missing-tool")?;
    support::write_config(
        root.path(),
        &[(
            "absent",
            "replen-lsp-command-that-is-not-installed",
            &[],
            &["fixture"],
            10,
        )],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-missing-tool-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "absent")?;
    let client = support::client(root.path(), &trust)?;
    let error = client
        .definition(&position("hello.fixture"))
        .err()
        .ok_or("an absent configured command is a missing tool")?;
    assert_eq!(error.code(), "lsp-missing-tool");
    assert_eq!(
        error.details()["command"],
        json!("replen-lsp-command-that-is-not-installed")
    );
    assert_eq!(
        error.details()["override"],
        json!("a `[[server]]` entry for `fixture`")
    );
    assert!(
        error.to_string().contains("[[server]]"),
        "the refusal names the entry that can be added: {error}"
    );
    Ok(())
}

#[test]
fn a_configured_server_that_cannot_start_falls_through_and_says_so() -> TestResult {
    let (root, _) = support::workspace("lsp-fallthrough")?;
    let script = support::install_server(root.path())?;
    let missing_script = root.join("not-a-server.py");
    let broken = vec![
        missing_script.display().to_string(),
        "--column".to_owned(),
        "5".to_owned(),
    ];
    let good = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[
            ("broken", "python3", &broken, &["fixture"], 20),
            ("good", "python3", &good, &["fixture"], 10),
        ],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-fallthrough-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "broken")?;
    support::accept(root.path(), &trust, "good")?;
    let client = support::client(root.path(), &trust)?;
    let answer = client.definition(&position("hello.fixture"))?;
    assert_eq!(answer["server"], json!("good"));
    assert!(
        answer["fallbacks"].as_array().is_some_and(|fallbacks| {
            fallbacks.iter().any(|fallback| {
                fallback
                    .as_str()
                    .is_some_and(|fallback| fallback.contains("broken"))
            })
        }),
        "the fall-through names the server that failed: {}",
        answer["fallbacks"]
    );
    Ok(())
}

#[test]
fn a_document_change_follows_the_servers_sync_kind() -> TestResult {
    let (root, _) = support::workspace("lsp-sync")?;
    let script = support::install_server(root.path())?;
    let mut args = support::arguments(&script, 5);
    args.push("--sync".to_owned());
    args.push("2".to_owned());
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-sync-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = support::client(root.path(), &trust)?;

    // The first call opens the document as version 1.
    client.definition(&position("hello.fixture"))?;
    let status = client.server_status(Some("fixture"))?;
    assert_eq!(status["sessions"][0]["document_sync"], json!("incremental"));

    // The file moves on disk. The next call must send a change the server can
    // apply; the fixture answers hover with the length of the text it holds, so
    // a full-file replacement expressed as a range is proven by the number.
    let changed = "fixture symbol changed\nsecond line\n";
    std::fs::write(root.join("hello.fixture"), changed)?;
    let hover = client.hover(&position("hello.fixture"))?;
    assert_eq!(
        hover["contents"]["value"],
        json!(format!("fixture hover: {}", changed.len()))
    );
    Ok(())
}

#[test]
fn the_restart_bound_survives_a_recreated_session() -> TestResult {
    let (root, _) = support::workspace("lsp-restart-carry")?;
    let script = support::install_server(root.path())?;
    let log = root.join("server.log");
    let args = vec![
        script.display().to_string(),
        "--column".to_owned(),
        "5".to_owned(),
        "--crash-always".to_owned(),
        "textDocument/hover".to_owned(),
        "--log".to_owned(),
        log.display().to_string(),
    ];
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-restart-carry-record")?;
    let trust = record.path().join("trust.toml");
    support::accept(root.path(), &trust, "fixture")?;
    let client = Lsp::open(root.path())?
        .with_trust_path(&trust)
        .with_config(SessionConfig {
            request_timeout: Duration::from_secs(10),
            startup_timeout: Duration::from_secs(10),
            diagnostics_settle: Duration::from_secs(2),
            max_restarts: 1,
            idle: Duration::from_secs(3600),
        });

    assert_eq!(
        client.definition(&position("hello.fixture"))?["locations"][0]["line"],
        json!(1)
    );
    // The first call spends the one restart and then dies again; the second
    // call must not be handed a fresh budget by the dropped session.
    assert!(client.hover(&position("hello.fixture")).is_err());
    assert!(client.hover(&position("hello.fixture")).is_err());
    let methods = std::fs::read_to_string(&log)?;
    let hovers = methods
        .lines()
        .filter(|line| *line == "textDocument/hover")
        .count();
    assert_eq!(
        hovers, 3,
        "the second call got no restart budget: the server saw {hovers} hover attempts\n{methods}"
    );
    Ok(())
}
