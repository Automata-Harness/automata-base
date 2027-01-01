//! The `ai-manager` contract, checked against the code that serves it.
//!
//! `integration/ai-manager/contract.json` is the harness's half of the
//! `ai-manager` integration: the protocol version, the feature flags, the four
//! verbs a runner asks for, the event kinds it reads, the refusal vocabulary
//! and the state-ownership split. It is versioned so an external consumer can
//! pin it, which is only worth anything if it cannot drift away from what this
//! tree actually serves.
//!
//! This file is that guarantee, in three parts:
//!
//! 1. **The fixture is the code.** Every field the fixture states is compared
//!    with the value `replen_proto` and `replen_core` produce - the method table, each
//!    method's params, the refusal set with its class and JSON-RPC integer, the
//!    feature set, the frame bound and the event envelope. A member added to the
//!    protocol without the fixture reddens here.
//! 2. **The server accepts it.** A real [`Hub`] is served over a socket pair and
//!    each fixture method is called with the fixture's own field names. The
//!    answer must not be `protocol.unknown_method`, `protocol.unknown_field` or
//!    `protocol.invalid_params`: those three are the ways a fixture can name a
//!    surface the daemon does not have.
//! 3. **The document agrees.** Every event kind the fixture names appears in
//!    `docs/protocol.md`, so the fixture cannot invent a kind the prose contract
//!    never described.
//!
//! No part of this reads the `ai-manager` repository, and nothing here may: the
//! runner, the portfolio and the dependency edge live there.

use std::collections::BTreeSet;
use std::error::Error;
use std::io::BufReader;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::Arc;

use replen_base::replen_client::runner;
use replen_base::replen_core::{PROTOCOL, RunId, SessionId};
use replen_base::replen_proto::client::Client;
use replen_base::replen_proto::event::EVENT_METHOD;
use replen_base::replen_proto::frame::MAX_FRAME_BYTES;
use replen_base::replen_proto::handshake::{ClientInfo, FeatureSet, Hello, ServerIdentity};
use replen_base::replen_proto::message::JSONRPC;
use replen_base::replen_proto::method::{
    BudgetGet, BudgetReport, Method, PromptAccepted, SessionCreate, SessionCreated, SessionList,
    SessionListResult, SessionQuestion, SessionQuestionResult, SessionResume, SessionResumed,
    SessionSummary, WorkflowGraph, WorkflowGraphView,
};
use replen_base::replen_proto::server::{Backend, CallContext, Hub, Limits};
use replen_base::replen_proto::{Code, PendingEvent, Refusal, Value};

/// The fixture, as this tree's own path names it.
fn contract_path() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-client"))
        .join("../../integration/ai-manager/contract.json")
}

/// The protocol document the fixture is checked against.
fn protocol_doc_path() -> PathBuf {
    PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/src/replen-client"))
        .join("../../docs/protocol.md")
}

fn contract() -> Result<Value, Box<dyn Error>> {
    let text = std::fs::read_to_string(contract_path())?;
    Ok(serde_json::from_str(&text)?)
}

fn strings(value: &Value, member: &str) -> Vec<String> {
    value[member].as_array().map_or_else(Vec::new, |rows| {
        rows.iter()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect()
    })
}

#[test]
fn the_fixture_names_the_protocol_the_daemon_serves() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    assert_eq!(
        contract["contract"], "replen.manager",
        "the fixture names the contract it is a half of"
    );
    assert_eq!(
        contract["version"], 2,
        "a shape change is a version bump, so a consumer can pin one"
    );
    assert_eq!(
        contract["protocol"],
        PROTOCOL.to_string(),
        "the fixture's version is this build's"
    );
    let features: BTreeSet<String> = strings(&contract, "features").into_iter().collect();
    let served: BTreeSet<String> = FeatureSet::server().iter().map(str::to_owned).collect();
    assert_eq!(
        features, served,
        "the fixture advertises exactly the flags this build implements"
    );
    assert_eq!(
        contract["frame"]["max_bytes"], MAX_FRAME_BYTES,
        "the fixture's frame bound is the protocol's"
    );
    assert_eq!(
        contract["frame"]["delimiter"], "\n",
        "a frame is one line: the transport rule the fixture states"
    );
    assert_eq!(
        contract["frame"]["encoding"],
        format!("jsonrpc-{JSONRPC}"),
        "the fixture's envelope is the one `replen_proto` writes, not a retyped name"
    );
    Ok(())
}

#[test]
fn the_fixture_carries_the_whole_refusal_vocabulary() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let rows = contract["refusals"].as_array().cloned().unwrap_or_default();
    let stated: Vec<(&str, &str, i64)> = rows
        .iter()
        .map(|row| {
            (
                row["code"].as_str().unwrap_or_default(),
                row["class"].as_str().unwrap_or_default(),
                row["rpc"].as_i64().unwrap_or_default(),
            )
        })
        .collect();
    let served: Vec<(&str, &str, i64)> = Code::ALL
        .iter()
        .map(|code| (code.text(), code.class().text(), i64::from(code.rpc())))
        .collect();
    assert_eq!(
        stated, served,
        "a refusal code, its class or its integer moved without the fixture"
    );
    Ok(())
}

#[test]
fn every_verb_names_a_method_and_its_exact_params() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let verbs = contract["verbs"].as_array().cloned().unwrap_or_default();
    let names: Vec<&str> = verbs
        .iter()
        .filter_map(|verb| verb["verb"].as_str())
        .collect();
    assert_eq!(
        names,
        vec!["report", "evidence", "ask", "status"],
        "the four operations a runner asks for, and no fifth"
    );
    for verb in &verbs {
        for method in verb["methods"].as_array().cloned().unwrap_or_default() {
            let name = method["method"].as_str().unwrap_or_default();
            let parsed = Method::parse(name).map_err(|refusal| {
                format!("the fixture names an unknown method `{name}`: {refusal}")
            })?;
            let params = strings(&method, "params");
            assert_eq!(
                params,
                parsed.allowed_fields(),
                "`{name}`'s params moved: the fixture says {params:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn every_event_kind_the_fixture_names_is_in_the_protocol_document() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let doc = std::fs::read_to_string(protocol_doc_path())?;
    let mut kinds = strings(&contract["event"], "kinds");
    for verb in contract["verbs"].as_array().cloned().unwrap_or_default() {
        kinds.extend(strings(&verb, "events"));
    }
    assert!(!kinds.is_empty(), "the fixture names no event kinds");
    for kind in kinds {
        assert!(
            doc.contains(&format!("`{kind}`")),
            "the fixture names `{kind}`, which docs/protocol.md does not describe"
        );
    }
    assert_eq!(
        contract["event"]["method"], EVENT_METHOD,
        "the notification name is the protocol's"
    );
    Ok(())
}

#[test]
fn the_state_ownership_lists_share_no_entity() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let replen: BTreeSet<String> = strings(&contract["state_ownership"], "replen")
        .into_iter()
        .collect();
    let manager: BTreeSet<String> = strings(&contract["state_ownership"], "ai-manager")
        .into_iter()
        .collect();
    assert!(
        !replen.is_empty() && !manager.is_empty(),
        "both sides own something"
    );
    let both: Vec<&String> = replen.intersection(&manager).collect();
    assert!(
        both.is_empty(),
        "an entity owned by both is two writers: {both:?}"
    );
    for owned in ["portfolio", "schedule", "merge_queue", "owner_console"] {
        assert!(
            !replen.contains(owned),
            "`{owned}` is ai-manager's, not this daemon's"
        );
    }
    for owned in ["event_log", "code_graph", "vault"] {
        assert!(
            replen.contains(owned),
            "the fixture must say that `{owned}` stays with this daemon"
        );
    }
    Ok(())
}

/// The backend behind the conformance hub: enough to answer each fixture verb.
///
/// It is a fixture, not a second daemon: every method it implements is the
/// protocol's own, and a method it does not implement is the hub's default
/// `protocol.unsupported_method`, which the conformance check accepts.
#[derive(Default)]
struct FixtureBackend;

impl Backend for FixtureBackend {
    fn session_create(
        &self,
        ctx: &CallContext<'_>,
        params: SessionCreate,
    ) -> Result<SessionCreated, Refusal> {
        let session = SessionId::generate();
        ctx.events
            .publish(PendingEvent::session(session, "session.created"))?;
        let _ = params;
        Ok(SessionCreated { session })
    }

    fn session_list(
        &self,
        _ctx: &CallContext<'_>,
        _params: SessionList,
    ) -> Result<SessionListResult, Refusal> {
        let session = SessionId::generate();
        Ok(SessionListResult {
            sessions: vec![SessionSummary {
                session,
                title: None,
                last_seq: 0,
            }],
        })
    }

    fn session_resume(
        &self,
        _ctx: &CallContext<'_>,
        params: SessionResume,
    ) -> Result<SessionResumed, Refusal> {
        Ok(SessionResumed {
            session: params.session,
            title: None,
            last_seq: 0,
        })
    }

    fn session_prompt(
        &self,
        ctx: &CallContext<'_>,
        params: replen_base::replen_proto::method::SessionPrompt,
    ) -> Result<PromptAccepted, Refusal> {
        let run = RunId::generate();
        ctx.events
            .publish(PendingEvent::session(params.session, "prompt.submitted"))?;
        Ok(PromptAccepted {
            session: params.session,
            run,
        })
    }

    fn session_question(
        &self,
        _ctx: &CallContext<'_>,
        _params: SessionQuestion,
    ) -> Result<SessionQuestionResult, Refusal> {
        Ok(SessionQuestionResult {
            question: None,
            accepted: false,
        })
    }

    fn budget_get(
        &self,
        _ctx: &CallContext<'_>,
        params: BudgetGet,
    ) -> Result<BudgetReport, Refusal> {
        Ok(BudgetReport {
            session: params.session,
            pool: replen_base::replen_proto::method::PoolView::default(),
            totals: replen_base::replen_proto::method::TotalsView::default(),
            models: Vec::new(),
            agents: Vec::new(),
            hidden: Vec::new(),
            children: Vec::new(),
            turns: Vec::new(),
            turns_total: 0,
            turns_dropped: 0,
            routes: Vec::new(),
            context: None,
            providers: Vec::new(),
            money: None,
            pricing: Vec::new(),
            notes: Vec::new(),
        })
    }

    fn workflow_graph(
        &self,
        _ctx: &CallContext<'_>,
        _params: WorkflowGraph,
    ) -> Result<WorkflowGraphView, Refusal> {
        Ok(WorkflowGraphView {
            workflow: String::from("board"),
            hash: String::from("0"),
            sealed: true,
            layer: String::from("built-in"),
            entry: String::from("start"),
            run: None,
            nodes: Vec::new(),
            edges: Vec::new(),
            total_nodes: 0,
            total_edges: 0,
            cut: false,
        })
    }
}

/// A client over one end of a socket pair, with the hub serving the other.
fn connected() -> Result<replen_base::replen_client::SocketClient, Box<dyn Error>> {
    let (client_end, server_end) = UnixStream::pair()?;
    // A deadline, not a sleep: a test that waits for an event the hub will
    // never deliver must red in seconds instead of hanging the suite.
    client_end.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    let hub = Arc::new(Hub::new(
        Arc::new(FixtureBackend),
        ServerIdentity::new("replend", "0.1.0"),
        Limits::default(),
    ));
    let reader = server_end.try_clone()?;
    let disconnect = Arc::new(server_end.try_clone()?);
    hub.attach(reader, server_end, disconnect);
    let client = Client::new(BufReader::new(client_end.try_clone()?), client_end);
    Ok(client)
}

/// The value a fixture field name is filled with, or `None` when the test has
/// no answer for it - which is itself a finding: a new param needs a filler.
fn fill(name: &str, session: SessionId) -> Option<Value> {
    match name {
        "session" => Some(Value::String(session.to_string())),
        "text" => Some(Value::String(String::from("a report from the runner"))),
        "question" => Some(Value::String(String::from("q_1"))),
        "answer" => Some(serde_json::json!({"index": 0})),
        _ => None,
    }
}

#[test]
fn the_server_accepts_every_method_and_param_the_fixture_names() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let mut client = connected()?;
    let mut features = FeatureSet::new();
    for flag in strings(&contract, "features") {
        features.insert(flag);
    }
    let welcome = client.handshake(Hello::new(
        PROTOCOL,
        ClientInfo::new("ai-manager-conformance", None),
        features,
    ))?;
    assert_eq!(
        welcome.protocol, PROTOCOL,
        "the handshake the fixture describes is the one the daemon completes"
    );
    let served: BTreeSet<&str> = welcome.features.iter().collect();
    for flag in strings(&contract, "features") {
        assert!(
            served.contains(flag.as_str()),
            "the daemon does not advertise `{flag}`, which the fixture promises"
        );
    }

    let session = SessionId::generate();
    for verb in contract["verbs"].as_array().cloned().unwrap_or_default() {
        for method in verb["methods"].as_array().cloned().unwrap_or_default() {
            let name = method["method"].as_str().unwrap_or_default();
            let parsed = Method::parse(name)?;
            let mut params = serde_json::Map::new();
            for field in strings(&method, "params") {
                let value = fill(&field, session).ok_or_else(|| {
                    format!("`{name}` names param `{field}` and this test has no filler for it")
                })?;
                params.insert(field, value);
            }
            let outcome = client.call_raw(parsed, &Value::Object(params));
            match outcome {
                Ok(_) => {}
                Err(error) => {
                    let code = error.code();
                    assert!(
                        !matches!(
                            code,
                            Some(Code::UnknownMethod | Code::UnknownField | Code::InvalidParams)
                        ),
                        "`{name}` is in the fixture but the daemon does not take it that way: {error}"
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn the_event_the_daemon_publishes_carries_the_fixtures_members() -> Result<(), Box<dyn Error>> {
    let contract = contract()?;
    let members: BTreeSet<String> = strings(&contract["event"], "members").into_iter().collect();
    let mut client = connected()?;
    client.handshake(Hello::new(
        PROTOCOL,
        ClientInfo::new("ai-manager-conformance", None),
        FeatureSet::new(),
    ))?;
    // A subscription must exist before the event is published: the hub delivers
    // to subscribers, and an event published before one is registered is in the
    // log but not on this connection.
    let subscription: replen_base::replen_proto::method::Subscription = client.call(
        Method::Subscribe,
        &replen_base::replen_proto::method::Subscribe {
            from: None,
            sessions: None,
        },
    )?;
    assert_eq!(subscription.cursor, 0, "an empty log starts at zero");
    // One `session.create` publishes `session.created`; the envelope it arrives
    // in is the one the fixture promises.
    let created: SessionCreated = client.call(
        Method::SessionCreate,
        &SessionCreate {
            title: None,
            agent: None,
        },
    )?;
    let event = client.next_event()?;
    assert_eq!(event.kind, "session.created");
    assert_eq!(event.session, Some(created.session));
    let encoded = serde_json::to_value(&event)?;
    let carried: BTreeSet<String> = encoded
        .as_object()
        .map_or_else(BTreeSet::new, |object| object.keys().cloned().collect());
    // Equality, not a subset: a subset reds on a member the daemon publishes
    // that the fixture omits, and stays green on a member the fixture promises
    // that the daemon never publishes - which is the drift a consumer would
    // hit at runtime, with no test to tell it.
    assert_eq!(
        carried,
        members,
        "the fixture's event members and the daemon's envelope are one set; \
         the daemon published {:?} and the fixture promises {:?}",
        carried.difference(&members).collect::<Vec<_>>(),
        members.difference(&carried).collect::<Vec<_>>(),
    );
    Ok(())
}

#[test]
fn the_runner_facade_reads_the_same_protocol_the_fixture_names() -> Result<(), Box<dyn Error>> {
    let mut client = connected()?;
    client.handshake(Hello::new(
        PROTOCOL,
        ClientInfo::new("ai-manager-conformance", None),
        FeatureSet::new(),
    ))?;
    client.call::<_, replen_base::replen_proto::method::Subscription>(
        Method::Subscribe,
        &replen_base::replen_proto::method::Subscribe {
            from: None,
            sessions: None,
        },
    )?;
    let session = SessionId::generate();
    let accepted = runner::report(&mut client, session, "run the item")?;
    assert_eq!(accepted.session, session);
    let event = client.next_event()?;
    assert_eq!(event.kind, "prompt.submitted");
    let evidence = runner::evidence(accepted.run, &[event]);
    assert_eq!(
        evidence,
        runner::Evidence::default(),
        "a prompt is not evidence of a tool call"
    );
    Ok(())
}
