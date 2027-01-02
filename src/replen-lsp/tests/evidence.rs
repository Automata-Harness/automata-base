//! The X7.7 evidence report, printed once and captured to a file.
//!
//! `target/evidence/X7.7/lsp-registry.txt` is produced from this test with
//! `--nocapture`; the assertions beside every section are what makes the report
//! a checked claim rather than a log. The scenarios are the item's evidence
//! list: the registry, two servers for one language, no configuration (the
//! probe and every losing reason), a workspace entry refused until trusted, an
//! AI proposal accepted and one refused for a missing command, and the fixture
//! server's definition and diagnostics.

mod support;

use std::path::Path;

use serde_json::Value;

use replen_base::replen_lsp::{ConfiguredServer, Lsp, ProposalState};

use support::TestResult;

fn print(title: &str, value: &Value) -> TestResult {
    println!("=== {title} ===");
    println!("{}", serde_json::to_string_pretty(value)?);
    println!();
    Ok(())
}

#[test]
fn the_registry_selection_trust_and_proposal_report() -> TestResult {
    let (root, _) = support::workspace("lsp-evidence")?;
    let script = support::install_server(root.path())?;
    let args = support::arguments(&script, 5);
    support::write_config(
        root.path(),
        &[("fixture", "python3", &args, &["fixture"], 10)],
    )?;
    let record = replen_base::replen_testkit::TempDir::new("lsp-evidence-record")?;
    let trust = record.path().join("trust.toml");
    let client = support::client(root.path(), &trust)?;

    report_registry(&client, root.path(), &trust)?;
    report_position_answers(&client)?;
    report_edit_answers(&client)?;
    report_missing_command(&client, root.path(), &trust)?;
    report_notes();
    report_two_servers()?;
    report_probe()?;
    report_proposals()?;
    Ok(())
}

/// The registry, the trust refusal, and the same entry once accepted.
fn report_registry(client: &Lsp, root: &Path, trust: &Path) -> TestResult {
    let status = client.server_status(None)?;
    assert!(
        status["registry"]["effective"]
            .as_array()
            .is_some_and(|entries| !entries.is_empty()),
        "the registry is reported"
    );
    print(
        "the registry (effective entries, with provenance)",
        &status["registry"],
    )?;

    let refused = client.select("fixture", None)?;
    assert!(refused.chosen.is_none());
    assert_eq!(refused.candidates[0].status, "refused");
    print(
        "a workspace entry refused until the trust record accepts it",
        &refused.to_json(),
    )?;
    let trust_refusal = client
        .definition(&replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "fixture",
            line: 1,
            character: 1,
            server: None,
        })
        .err()
        .ok_or("an untrusted entry must not run")?;
    assert_eq!(trust_refusal.code(), "lsp-trust-refused");
    println!("=== the trust refusal a call receives ===");
    println!("code: {}", trust_refusal.code());
    println!("{trust_refusal}");
    println!();

    support::accept(root, trust, "fixture")?;
    let accepted = client.select("fixture", None)?;
    assert_eq!(
        accepted
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("fixture")
    );
    print(
        &format!(
            "the same entry after `replen trust accept lsp:fixture@{}`",
            replen_base::replen_lsp::workspace_file()
        ),
        &accepted.to_json(),
    )?;
    Ok(())
}

/// The position and document answers a working server gives.
fn report_position_answers(client: &Lsp) -> TestResult {
    let definition = client.definition(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    })?;
    assert_eq!(definition["locations"][0]["line"], 1);
    print(
        "the fixture server's definition (1-based at the surface)",
        &definition,
    )?;

    let diagnostics = client.diagnostics(&replen_base::replen_lsp::DocumentRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        server: None,
    })?;
    assert_eq!(diagnostics["settled"], true);
    assert_eq!(diagnostics["diagnostics"].as_array().map(Vec::len), Some(1));
    print(
        "the fixture server's diagnostics and the settle flag",
        &diagnostics,
    )?;

    let references = client.references(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    })?;
    print("the fixture server's references", &references)?;
    let hover = client.hover(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    })?;
    print("the fixture server's hover", &hover)?;
    let symbols = client.symbols(&replen_base::replen_lsp::DocumentRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        server: None,
    })?;
    print("the fixture server's document symbols", &symbols)?;
    Ok(())
}

/// The edit answers: code actions, rename, call hierarchy, implementation.
fn report_edit_answers(client: &Lsp) -> TestResult {
    let actions = client.code_actions(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    })?;
    print("the fixture server's code actions", &actions)?;
    let rename = client.rename(&replen_base::replen_lsp::RenameRequest {
        position: replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "fixture",
            line: 1,
            character: 1,
            server: None,
        },
        new_name: "renamed",
    })?;
    print(
        "the fixture server's rename edit (nothing is written)",
        &rename,
    )?;
    let incoming = client.call_hierarchy(&replen_base::replen_lsp::HierarchyRequest {
        position: replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "fixture",
            line: 1,
            character: 1,
            server: None,
        },
        direction: "incoming",
    })?;
    print("the fixture server's incoming call hierarchy", &incoming)?;
    let outgoing = client.call_hierarchy(&replen_base::replen_lsp::HierarchyRequest {
        position: replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "fixture",
            line: 1,
            character: 1,
            server: None,
        },
        direction: "outgoing",
    })?;
    print("the fixture server's outgoing call hierarchy", &outgoing)?;
    let implementation = client.implementation(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: None,
    })?;
    print("the fixture server's implementations", &implementation)?;
    Ok(())
}

/// A configured entry whose command is absent, and the refusal it receives.
fn report_missing_command(client: &Lsp, root: &Path, trust: &Path) -> TestResult {
    support::write_config(
        root,
        &[(
            "absent",
            "replen-lsp-command-that-is-not-installed",
            &[],
            &["fixture"],
            10,
        )],
    )?;
    support::accept(root, trust, "absent")?;
    let missing_command = client
        .definition(&replen_base::replen_lsp::PositionRequest {
            file: Path::new("hello.fixture"),
            language: "fixture",
            line: 1,
            character: 1,
            server: None,
        })
        .err()
        .ok_or("an absent configured command must be refused")?;
    assert_eq!(missing_command.code(), "lsp-missing-tool");
    println!("=== a configured entry whose command is absent ===");
    println!("code: {}", missing_command.code());
    println!("{missing_command}");
    println!(
        "details: {}",
        serde_json::to_string(&missing_command.details())?
    );
    println!();
    Ok(())
}

/// The two design notes the report states rather than exercises.
fn report_notes() {
    println!("=== the launcher decision ===");
    println!(
        "The built-in `luau-lsp` is the direct command `luau-lsp lsp`. ADR-0016 \
         records the choice: a launcher is a site's configuration, a workspace \
         `[[server]]` entry whose `command` is the launcher."
    );
    println!();
    println!("=== reaping and restart wording ===");
    println!(
        "A session is reaped on its next use: `reap_idle` runs before an acquisition, \
         and a host may run it from its own timer. A restart count is carried across \
         a session recreated after a hard death, so a crash loop stays bounded."
    );
    println!();
}

/// Two servers for one language: the default and the explicitly named one.
fn report_two_servers() -> TestResult {
    let (two, _) = support::workspace("lsp-evidence-two")?;
    let script = support::install_server(two.path())?;
    let a = support::arguments(&script, 5);
    let b = support::arguments(&script, 7);
    support::write_config(
        two.path(),
        &[
            ("fixture-a", "python3", &a, &["fixture"], 20),
            ("fixture-b", "python3", &b, &["fixture"], 10),
        ],
    )?;
    let two_record = replen_base::replen_testkit::TempDir::new("lsp-evidence-two-record")?;
    let two_trust = two_record.path().join("trust.toml");
    support::accept(two.path(), &two_trust, "fixture-a")?;
    support::accept(two.path(), &two_trust, "fixture-b")?;
    let two_client = support::client(two.path(), &two_trust)?;
    let selection = two_client.select("fixture", None)?;
    assert_eq!(
        selection
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("fixture-a")
    );
    print(
        "two servers for one language: the default and the alternative",
        &selection.to_json(),
    )?;
    let explicit = two_client.definition(&replen_base::replen_lsp::PositionRequest {
        file: Path::new("hello.fixture"),
        language: "fixture",
        line: 1,
        character: 1,
        server: Some("fixture-b"),
    })?;
    assert_eq!(explicit["server"], "fixture-b");
    print("the explicit request reaches the other server", &explicit)?;
    Ok(())
}

/// No configuration: the probe winner and every losing reason.
fn report_probe() -> TestResult {
    let (probe, _) = support::workspace("lsp-evidence-probe")?;
    std::fs::write(
        probe.join("pyproject.toml"),
        "[project]\nname = \"fixture\"\n",
    )?;
    let bin = probe.join("bin");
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
    let probe_record = replen_base::replen_testkit::TempDir::new("lsp-evidence-probe-record")?;
    let probe_trust = probe_record.path().join("trust.toml");
    let probe_client = Lsp::open(probe.path())?
        .with_trust_path(&probe_trust)
        .with_search_path(vec![bin])
        .with_config(support::config());
    let probed = probe_client.select("python", None)?;
    assert_eq!(
        probed
            .chosen
            .as_ref()
            .map(replen_base::replen_lsp::ServerEntry::name),
        Some("pyright")
    );
    print(
        "no configuration: the probe's winner and every losing reason",
        &probed.to_json(),
    )?;
    Ok(())
}

/// A proposal accepted, and one refused for a missing command.
fn report_proposals() -> TestResult {
    let (proposals, _) = support::workspace("lsp-evidence-proposal")?;
    let proposal_script = support::install_server(proposals.path())?;
    let proposal_record =
        replen_base::replen_testkit::TempDir::new("lsp-evidence-proposal-record")?;
    let proposal_trust = proposal_record.path().join("trust.toml");
    let proposal_client = support::client(proposals.path(), &proposal_trust)?;
    let proposed = ConfiguredServer {
        name: "proposed".to_owned(),
        command: "python3".to_owned(),
        args: support::arguments(&proposal_script, 5),
        languages: vec!["fixture".to_owned()],
        roots: Vec::new(),
        initialization: None,
        priority: 10,
    };
    let proposal = proposal_client.propose("agent:evidence", proposed)?;
    assert_eq!(proposal.state, ProposalState::Proposed);
    let accepted = proposal_client.accept_proposal("proposed")?;
    assert_eq!(accepted.state, ProposalState::Accepted);
    let still_refused = proposal_client.select("fixture", None)?;
    assert!(still_refused.chosen.is_none());
    assert_eq!(still_refused.candidates[0].status, "refused");
    println!("=== an accepted proposal is still a workspace artifact ===");
    println!(
        "{}",
        serde_json::to_string_pretty(&still_refused.to_json())?
    );
    println!();

    let missing = ConfiguredServer {
        name: "missing".to_owned(),
        command: "replen-lsp-server-that-does-not-exist".to_owned(),
        args: Vec::new(),
        languages: vec!["other".to_owned()],
        roots: Vec::new(),
        initialization: None,
        priority: 10,
    };
    let refusal = proposal_client
        .propose("agent:evidence", missing)
        .err()
        .ok_or("an absent command must be refused")?;
    assert_eq!(refusal.code(), "lsp-missing-tool");
    println!("=== an AI proposal refused for a missing command ===");
    println!("code: {}", refusal.code());
    println!("{refusal}");
    println!();
    let recorded = proposal_client.server_status(Some("other"))?;
    assert_eq!(
        recorded["proposals"].as_array().map(std::vec::Vec::len),
        Some(2)
    );
    print(
        "the recorded proposals, with source and state, in server_status",
        &recorded["proposals"],
    )?;
    Ok(())
}
