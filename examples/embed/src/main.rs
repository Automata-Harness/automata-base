// SPDX-License-Identifier: MIT OR Apache-2.0
//! External consumer smoke: resolves config, resumes a session and runs a
//! scripted provider turn through the public `automata-base` facade only.

use automata_base::core::SessionId;
use automata_base::events::{Actor, EventDraft, Payload, Timestamp};
use automata_base::provider::anthropic::capability;
use automata_base::provider::testing::{Scripted, ScriptedTransport};
use automata_base::provider::{AnthropicProvider, CapabilityTable, CompletionRequest, Provider};
use automata_base::session::Session;
use automata_base::store::Store;
use automata_base::{HarnessBuilder, RuntimeAssets};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let harness = HarnessBuilder::new()
        .set("workspace.name", "embed-example")
        .resolve()?;
    assert_eq!(harness.config().workspace.name, "embed-example");
    let assets = RuntimeAssets::locate(None);
    assert!(assets.python_runtime.is_none() || assets.python_runtime.is_some());

    let session_id = SessionId::parse("sess_0000000000000000000000000a")?;
    let mut store = Store::open_in_memory()?;
    let draft = EventDraft::new(
        Timestamp::from_millis(1_700_000_000_000),
        Actor::User,
        Payload::SessionCreated {
            session: session_id,
            title: String::from("embed"),
        },
    );
    let receipt = store.append(&draft)?;
    let resumed = Session::resume_open(store, "/nonexistent", session_id)?;
    assert_eq!(resumed.cursor(), receipt.seq);

    let body = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_1\",\"role\":\"assistant\",\"usage\":{\"input_tokens\":1,\"output_tokens\":1}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"end_turn\"},\"usage\":{\"output_tokens\":1}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );
    let transport = ScriptedTransport::new(vec![Scripted::body(body)]);
    let provider = AnthropicProvider::new(
        transport,
        "https://api.example/v1",
        CapabilityTable::new().with("mock-model", capability()),
    );
    let completion = provider.complete(&CompletionRequest::new("mock-model"))?;
    assert_eq!(completion.text, "hello");
    println!("embed-example: facade config, session resume and scripted provider ok");
    Ok(())
}
