//! Endpoint metadata, probe and store tests for model discovery.

use std::path::Path;

use replen_base::replen_provider::discovery::{
    FactSource, ModelDeclaration, ModelProfile, ModelStore, PROBE_VERSION, ProbeOptions,
    ProfileProtocol, machine_state_root_in, parse_models, probe_model,
};
use replen_base::replen_provider::{Protocol, Scripted, ScriptedTransport};
use replen_base::replen_testkit::TempDir;
use serde_json::{Value, json};

type Fallible = Result<(), Box<dyn std::error::Error>>;

const REFUSELESS: &str = r#"{
  "object": "list",
  "data": [
    {
      "id": "deepseek-v4.1-flash-fast",
      "object": "model",
      "created": 1797864757,
      "owned_by": "refuseless",
      "vision": true,
      "context_length": 1048576,
      "max_output_tokens": 262144,
      "reasoning_efforts": ["off", "low", "high", "max"],
      "reasoning_default": "low",
      "pricing": {"currency": "USD", "input_per_m": 0.014}
    },
    {
      "id": "glm-5.3-abliterated",
      "created": 1797864757,
      "vision": false,
      "context_length": 1048576,
      "max_output_tokens": 131072,
      "reasoning_efforts": ["low", "medium", "high", "xhigh", "max"],
      "reasoning_default": "low"
    }
  ]
}"#;

#[test]
fn refuseless_metadata_is_read_without_defaults() -> Fallible {
    let payload: Value = serde_json::from_str(REFUSELESS)?;
    let models = parse_models(&payload)?;
    let fast = models
        .iter()
        .find(|model| model.id == "deepseek-v4.1-flash-fast")
        .ok_or("fast model missing")?;
    assert_eq!(fast.context, Some(1_048_576));
    assert_eq!(fast.max_output, Some(262_144));
    assert_eq!(
        fast.efforts.as_deref(),
        Some(["off", "low", "high", "max"].map(String::from).as_slice())
    );
    assert_eq!(fast.default_effort.as_deref(), Some("low"));
    assert_eq!(fast.vision, Some(true));
    assert_eq!(fast.revision.as_deref(), Some("1797864757"));
    assert!(fast.pricing.is_some());
    Ok(())
}

#[test]
fn a_minimal_listing_leaves_every_metadata_field_unknown() -> Fallible {
    let payload = json!({"data": [{"id": "plain-model"}]});
    let models = parse_models(&payload)?;
    assert_eq!(models.len(), 1);
    let model = &models[0];
    assert_eq!(model.context, None);
    assert_eq!(model.max_output, None);
    assert_eq!(model.efforts, None);
    assert_eq!(model.vision, None);
    assert_eq!(model.tools, None);
    Ok(())
}

#[test]
fn profile_combines_declared_and_probed_facts_and_endpoint_wins_config() -> Fallible {
    let payload: Value = serde_json::from_str(REFUSELESS)?;
    let declaration = parse_models(&payload)?
        .into_iter()
        .find(|model| model.id == "deepseek-v4.1-flash-fast")
        .ok_or("missing model")?;
    let mut profile = ModelProfile::new(
        "refuseless",
        "https://api.refuseless.com/v1",
        "deepseek-v4.1-flash-fast",
        Protocol::ChatCompletions,
        declaration.revision.clone(),
        1_700_000_000,
    );
    profile.apply_declaration(&declaration, 1_700_000_000);
    assert_eq!(profile.context_window(), Some(1_048_576));
    assert_eq!(profile.default_effort_value(), Some("low"));
    assert_eq!(profile.protocol, ProfileProtocol::ChatCompletions);
    let effective = profile.context.effective(Some(128_000));
    assert_eq!(effective.value, Some(1_048_576));
    assert_eq!(effective.source, FactSource::Endpoint);
    let conflict = effective.conflict.ok_or("expected config conflict")?;
    assert_eq!(conflict.config, 128_000);
    assert_eq!(conflict.endpoint, 1_048_576);
    let missing = profile.max_output.effective(Some(8_192));
    assert_eq!(missing.value, Some(262_144));
    Ok(())
}

fn chat_response(content: &str) -> String {
    json!({
        "choices": [{"message": {"role": "assistant", "content": content}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 1}
    })
    .to_string()
}

#[test]
fn a_bounded_probe_measures_acceptance_and_observation() -> Fallible {
    let tool_call = json!({
        "choices": [{"message": {"role": "assistant", "content": null,
            "tool_calls": [{"id": "c1", "type": "function",
                "function": {"name": "replen_probe_ping", "arguments": "{}"}}]}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
    })
    .to_string();
    let parallel_calls = json!({
        "choices": [{"message": {"role": "assistant", "content": null,
            "tool_calls": [
                {"id": "c1", "type": "function", "function": {"name": "replen_probe_a", "arguments": "{}"}},
                {"id": "c2", "type": "function", "function": {"name": "replen_probe_b", "arguments": "{}"}}
            ]}}],
        "usage": {"prompt_tokens": 10, "completion_tokens": 2}
    })
    .to_string();
    let basic = json!({
        "choices": [{"message": {"role": "assistant", "content": "ok", "reasoning_content": "because"}}],
        "usage": {"prompt_tokens": 5, "completion_tokens": 1}
    })
    .to_string();
    let script = vec![
        Scripted::body(basic),
        Scripted::body(
            "data: {\"choices\":[{\"delta\":{\"content\":\"ok\"}}]}\n\ndata: [DONE]\n\n",
        ),
        Scripted::body(tool_call),
        Scripted::body(parallel_calls),
        Scripted::body(chat_response("ok")),
        Scripted::body(
            json!({
                "choices": [{"message": {"role": "assistant", "content": "{\"ok\": true}"}}],
                "usage": {"prompt_tokens": 5, "completion_tokens": 3}
            })
            .to_string(),
        ),
        Scripted::body(chat_response("ok")),
        Scripted::body(chat_response("ok")),
    ];
    let transport = ScriptedTransport::new(script);
    let declaration = ModelDeclaration {
        id: String::from("m"),
        efforts: Some(vec![String::from("low"), String::from("high")]),
        ..ModelDeclaration::default()
    };
    let report = probe_model(
        &transport,
        "https://example.test/v1",
        Protocol::ChatCompletions,
        "m",
        &declaration,
        &ProbeOptions {
            cache: false,
            vision: false,
        },
    )?;
    assert!(report.reachable);
    assert_eq!(report.reasoning.value, Some(true));
    assert_eq!(report.streaming.value, Some(true));
    assert_eq!(report.tools.value, Some(true));
    assert_eq!(report.parallel_tools.value, Some(true));
    assert_eq!(report.strict_schema.value, Some(true));
    assert_eq!(report.json_mode.value, Some(true));
    assert_eq!(
        report.efforts.value.as_deref(),
        Some(["low", "high"].map(String::from).as_slice())
    );
    assert_eq!(report.probe_version, PROBE_VERSION);
    assert_eq!(transport.sends(), 8);
    Ok(())
}

#[test]
fn an_effort_refusal_names_the_allowed_levels_as_evidence() -> Fallible {
    let error = json!({
        "error": {
            "code": "bad_request",
            "message": "This model does not offer reasoning effort medium. Use off, low, high, or max."
        }
    })
    .to_string();
    let script = vec![
        Scripted::body(chat_response("ok")),
        Scripted::body("data: [DONE]\n\n"),
        Scripted::body(chat_response("ok")),
        Scripted::body(chat_response("ok")),
        Scripted::body(chat_response("ok")),
        Scripted::body(chat_response("ok")),
        Scripted::status(400, error),
    ];
    let transport = ScriptedTransport::new(script);
    let declaration = ModelDeclaration {
        id: String::from("m"),
        efforts: Some(vec![String::from("medium")]),
        ..ModelDeclaration::default()
    };
    let report = probe_model(
        &transport,
        "https://example.test/v1",
        Protocol::ChatCompletions,
        "m",
        &declaration,
        &ProbeOptions {
            cache: false,
            vision: false,
        },
    )?;
    assert_eq!(
        report.efforts.value.as_deref(),
        Some(["off", "low", "high", "max"].map(String::from).as_slice())
    );
    assert!(
        report
            .efforts
            .evidence
            .as_deref()
            .is_some_and(|text| text.contains("Use off, low, high, or max"))
    );
    Ok(())
}

#[test]
fn a_prose_answer_does_not_turn_tools_off() -> Fallible {
    // A 200 carrying text instead of a tool call is acceptance, not refusal.
    let script = vec![
        Scripted::body(chat_response("ok")),
        Scripted::body("data: [DONE]\n\n"),
        Scripted::body(chat_response("I would rather answer in prose.")),
    ];
    let transport = ScriptedTransport::new(script);
    let declaration = ModelDeclaration {
        id: String::from("m"),
        efforts: Some(Vec::new()),
        ..ModelDeclaration::default()
    };
    let report = probe_model(
        &transport,
        "https://example.test/v1",
        Protocol::ChatCompletions,
        "m",
        &declaration,
        &ProbeOptions {
            cache: false,
            vision: false,
        },
    )?;
    assert_eq!(report.tools.value, Some(true));
    assert_eq!(
        report.tools.kind,
        replen_base::replen_provider::discovery::FactKind::Accepted
    );
    Ok(())
}

#[test]
fn the_machine_store_round_trips_and_ignores_stale_schema() -> Fallible {
    let dir = TempDir::new("model-store")?;
    let store = ModelStore::at(dir.path());
    let mut profile = ModelProfile::new(
        "refuseless",
        "https://api.refuseless.com/v1",
        "deepseek-v4.1-flash-fast",
        Protocol::ChatCompletions,
        Some(String::from("1")),
        10,
    );
    profile.context =
        replen_base::replen_provider::discovery::Fact::endpoint(1_048_576, "context_length", 10);
    store.save(&profile)?;
    let on_disk = std::fs::read_to_string(dir.path().join("profiles.json"))?;
    assert!(
        !on_disk.contains("authorization"),
        "no auth header is stored"
    );
    assert!(!on_disk.contains("sk-secret"), "no credential is stored");
    let mut newer = profile.clone();
    newer.probe_version = Some(PROBE_VERSION + 1);
    assert!(!newer.is_current(), "a future probe version is stale");
    let loaded = store.get(
        "refuseless",
        "https://api.refuseless.com/v1",
        "deepseek-v4.1-flash-fast",
    )?;
    assert_eq!(loaded.as_ref(), Some(&profile));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let file = std::fs::metadata(dir.path().join("profiles.json"))?;
        assert_eq!(file.permissions().mode() & 0o777, 0o600);
        let directory = std::fs::metadata(dir.path())?;
        assert_eq!(directory.permissions().mode() & 0o777, 0o700);
    }
    // A stale schema is ignored, not migrated.
    std::fs::write(
        dir.path().join("profiles.json"),
        r#"{"schema": 999, "profiles": []}"#,
    )?;
    assert_eq!(store.load()?.len(), 0);
    Ok(())
}

#[test]
fn the_state_root_follows_xdg_and_overrides() {
    use std::ffi::OsStr;
    assert_eq!(
        machine_state_root_in(
            Some(OsStr::new("/var/state")),
            Some(OsStr::new("/xdg")),
            Some(OsStr::new("/home/u")),
        ),
        Some(std::path::PathBuf::from("/var/state"))
    );
    assert_eq!(
        machine_state_root_in(None, Some(OsStr::new("/xdg")), Some(OsStr::new("/home/u"))),
        Some(std::path::PathBuf::from("/xdg/replen"))
    );
    assert_eq!(
        machine_state_root_in(None, None, Some(OsStr::new("/home/u"))),
        Some(std::path::PathBuf::from("/home/u/.local/state/replen"))
    );
    assert_eq!(
        machine_state_root_in(
            None,
            Some(OsStr::new("relative")),
            Some(OsStr::new("/home/u"))
        ),
        Some(std::path::PathBuf::from("/home/u/.local/state/replen"))
    );
    assert!(Path::new("/xdg/replen/models").is_absolute());
}
