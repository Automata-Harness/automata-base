// SPDX-License-Identifier: MIT OR Apache-2.0
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use replen_base::replen_session::memory::{
    MemoryEntry, MemoryError, MemoryPolicy, MemoryProvenance, MemoryScope, MemoryStore,
};
use replen_base::replen_session::search::{
    SEARCH_INDEX_SCHEMA, SearchDocument, SearchFilter, SessionSearchIndex,
};

fn doc(
    workspace: &str,
    session: &str,
    seq: u64,
    timestamp_ms: u64,
    kind: &str,
    text: &str,
) -> SearchDocument {
    SearchDocument {
        workspace: workspace.to_owned(),
        session_id: session.to_owned(),
        seq,
        timestamp_ms,
        kind: kind.to_owned(),
        text: text.to_owned(),
        tool: None,
        status: None,
        archived: false,
        deleted: false,
        redacted: false,
    }
}

#[test]
fn search_index_filters_ranks_snippets_and_updates_incrementally() {
    let mut index = SessionSearchIndex::new();
    let mut first = doc("ws_a", "s1", 1, 100, "prompt", "Fix parser streaming bug");
    first.status = Some(String::from("complete"));
    let mut tool = doc(
        "ws_a",
        "s1",
        2,
        200,
        "tool_call",
        "cargo test parser passes",
    );
    tool.tool = Some(String::from("cargo"));
    tool.status = Some(String::from("ok"));
    let mut other = doc("ws_a", "s2", 1, 300, "prompt", "parser docs for workspace");
    other.status = Some(String::from("complete"));
    index
        .upsert_session("ws_a", "s1", [first, tool])
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert s1"));
    index
        .upsert_session("ws_a", "s2", [other])
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert s2"));
    index
        .upsert(doc(
            "ws_b",
            "s1",
            1,
            400,
            "prompt",
            "parser belongs elsewhere",
        ))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "upsert ws_b"));
    assert_eq!(index.len(), 4);
    assert_eq!(
        index.search("", &SearchFilter::for_workspace("ws_a")).len(),
        0
    );

    let hits = index.search("parser", &SearchFilter::for_workspace("ws_a"));
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().all(|hit| hit.workspace == "ws_a"));
    assert_eq!(hits[0].session_id, "s2");
    assert!(hits[0].snippet.contains("parser"));
    assert_eq!(hits[0].source_link, "session://ws_a/s2/prompt#1");
    assert!(hits.iter().all(|hit| hit.score >= 10));

    let mut session = SearchFilter::for_workspace("ws_a");
    session.session_id = Some(String::from("s1"));
    let s1_hits = index.search("parser", &session);
    assert_eq!(s1_hits.len(), 2);
    assert!(s1_hits.iter().all(|hit| hit.session_id == "s1"));

    let mut tool_filter = SearchFilter::for_workspace("ws_a");
    tool_filter.tool = Some(String::from("cargo"));
    tool_filter.status = Some(String::from("ok"));
    let tool_hits = index.search("parser", &tool_filter);
    assert_eq!(tool_hits.len(), 1);
    assert_eq!(tool_hits[0].kind, "tool_call");

    let mut date_filter = SearchFilter::for_workspace("ws_a");
    date_filter.date_from_ms = Some(250);
    let date_hits = index.search("parser", &date_filter);
    assert_eq!(date_hits.len(), 1);
    assert_eq!(date_hits[0].session_id, "s2");

    let ws_b = index.search("parser", &SearchFilter::for_workspace("ws_b"));
    assert_eq!(ws_b.len(), 1);
    assert_eq!(ws_b[0].workspace, "ws_b");

    let replacement = vec![doc("ws_a", "s1", 1, 500, "prompt", "retry policy updated")];
    index
        .upsert_session("ws_a", "s1", replacement)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "replace s1"));
    assert_eq!(index.len(), 3);
    assert_eq!(index.search("parser", &session).len(), 0);
    assert_eq!(
        index
            .search("retry", &SearchFilter::for_workspace("ws_a"))
            .len(),
        1
    );
}

#[test]
fn search_index_redacts_secrets_and_respects_archive_delete_redact() {
    let mut index = SessionSearchIndex::new();
    index
        .upsert(doc(
            "ws_a",
            "secret_session",
            1,
            100,
            "prompt",
            "token sk-canary-12345678 should never persist",
        ))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "secret doc"));
    let json = index
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "json"));
    assert!(!json.contains("sk-canary"));
    assert!(json.contains("[REDACTED]"));
    let filter = SearchFilter::for_workspace("ws_a");
    assert_eq!(index.search("canary", &filter).len(), 0);
    assert_eq!(index.search("token", &filter).len(), 0);
    let mut include_redacted = filter.clone();
    include_redacted.include_redacted = true;
    let redacted_hits = index.search("secret_session", &include_redacted);
    assert_eq!(redacted_hits.len(), 1);
    assert_eq!(redacted_hits[0].snippet, "[REDACTED]");

    let mut normal = SearchDocument::new_for_test("ws_a", "visible", 1, 200, "parser");
    normal.redacted = false;
    index
        .upsert_session("ws_a", "visible", [normal])
        .unwrap_or_else(|error| panic!("{}: {error:?}", "visible"));
    index.archive_session("ws_a", "visible");
    assert_eq!(index.search("parser", &filter).len(), 0);
    let mut archived_filter = filter.clone();
    archived_filter.include_archived = true;
    assert_eq!(index.search("parser", &archived_filter).len(), 1);
    index.delete_session("ws_a", "visible");
    assert_eq!(index.search("parser", &archived_filter).len(), 0);
    let mut deleted_filter = archived_filter;
    deleted_filter.include_deleted = true;
    assert_eq!(index.search("parser", &deleted_filter).len(), 1);
    index.redact_session("ws_a", "visible");
    assert_eq!(index.search("parser", &deleted_filter).len(), 0);
    let mut all = deleted_filter;
    all.include_redacted = true;
    all.session_id = Some(String::from("visible"));
    let hits = index.search("prompt", &all);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].snippet, "[REDACTED]");
    assert_eq!(index.remove_session("ws_a", "visible"), 1);
    assert_eq!(index.search("parser", &filter).len(), 0);
    let parsed = SessionSearchIndex::from_json(&json)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "round trip"));
    assert_eq!(parsed.schema, SEARCH_INDEX_SCHEMA);
}

trait DocTestExt {
    fn new_for_test(workspace: &str, session: &str, seq: u64, ts: u64, text: &str) -> Self;
}

impl DocTestExt for SearchDocument {
    fn new_for_test(workspace: &str, session: &str, seq: u64, ts: u64, text: &str) -> Self {
        doc(workspace, session, seq, ts, "prompt", text)
    }
}

#[test]
fn search_index_large_fixture_meets_latency_budget_and_round_trips_json() {
    let mut index = SessionSearchIndex::new();
    for number in 0..2_000_u64 {
        let session = format!("s{}", number % 100);
        let kind = if number % 3 == 0 {
            "tool_call"
        } else {
            "prompt"
        };
        let text = if number % 500 == 0 {
            format!("needle parser optimization number {number}")
        } else {
            format!("routine session text number {number}")
        };
        let mut item = doc("ws_large", &session, number, number * 10, kind, &text);
        item.tool = (kind == "tool_call").then(|| String::from("cargo"));
        index
            .upsert(item)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "bulk upsert"));
    }
    assert_eq!(index.len(), 2_000);
    let started = Instant::now();
    let mut filter = SearchFilter::for_workspace("ws_large");
    filter.limit = 10;
    let hits = index.search("needle parser", &filter);
    let elapsed = started.elapsed();
    assert_eq!(hits.len(), 4);
    assert!(hits.iter().all(|hit| hit.workspace == "ws_large"));
    assert!(elapsed < Duration::from_secs(2), "search took {elapsed:?}");
    let mut filter = SearchFilter::for_workspace("ws_large");
    filter.tool = Some(String::from("cargo"));
    assert_eq!(index.search("needle", &filter).len(), 2);
    let serialized = index
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "serialize large index"));
    assert!(
        serialized.len() > 100_000 && serialized.len() < 4_000_000,
        "unexpected serialized index size {}",
        serialized.len()
    );
    let restored = SessionSearchIndex::from_json(&serialized)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "restore large index"));
    assert_eq!(restored.len(), 2_000);
    assert_eq!(
        restored
            .search("needle parser", &SearchFilter::for_workspace("ws_large"))
            .len(),
        4
    );
}

fn memory_entry(
    id: &str,
    scope: MemoryScope,
    workspace: Option<&str>,
    session: Option<&str>,
    text: &str,
) -> MemoryEntry {
    MemoryEntry {
        id: id.to_owned(),
        scope,
        workspace: workspace.map(str::to_owned),
        session_id: session.map(str::to_owned),
        text: text.to_owned(),
        tags: vec![String::from("deploy")],
        provenance: MemoryProvenance {
            session_id: session.unwrap_or("seed").to_owned(),
            seq: 7,
            created_at_ms: 1_000,
            confidence: 85,
        },
        redacted: false,
    }
}

fn record_secret(store: &mut MemoryStore, policy: &MemoryPolicy) {
    let secret = memory_entry(
        "secret",
        MemoryScope::Workspace,
        Some("ws_a"),
        None,
        "deploy token ghp_secret1234567890 must not persist",
    );
    store
        .remember(secret, policy, 1_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "redacted remember"));
    let json = store
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "memory json"));
    assert!(!json.contains("ghp_secret"));
    assert!(json.contains("[REDACTED]"));
}

#[test]
fn memory_is_opt_in_provenanced_redacted_and_scope_isolated() {
    let mut store = MemoryStore::new();
    let entry = memory_entry(
        "m1",
        MemoryScope::Session,
        Some("ws_a"),
        Some("s1"),
        "deploy retry policy is exponential",
    );
    let default_policy = MemoryPolicy::default();
    assert!(matches!(
        store.remember(entry.clone(), &default_policy, 1_000),
        Err(MemoryError::Disabled)
    ));

    let mut policy = MemoryPolicy {
        enabled: true,
        allowed_scopes: BTreeSet::from([MemoryScope::Session, MemoryScope::Workspace]),
        ..MemoryPolicy::default()
    };
    assert!(
        store
            .remember(entry, &policy, 1_000)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "remember session"))
    );
    let workspace_entry = memory_entry(
        "m2",
        MemoryScope::Workspace,
        Some("ws_a"),
        None,
        "deploy pipeline uses blue green release",
    );
    store
        .remember(workspace_entry, &policy, 1_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "remember workspace"));
    let global_entry = memory_entry("m3", MemoryScope::Global, None, None, "global deploy note");
    assert!(matches!(
        store.remember(global_entry.clone(), &policy, 1_000),
        Err(MemoryError::ScopeDisabled)
    ));
    policy.allowed_scopes.insert(MemoryScope::Global);
    store
        .remember(global_entry, &policy, 1_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "remember global"));
    record_secret(&mut store, &policy);

    let hits = store.retrieve("deploy", &policy, "ws_a", "s1", 2_000);
    assert_ne!(hits.len(), 0);
    assert!(hits.iter().any(|hit| hit.entry.id == "m1"));
    assert!(hits.iter().any(|hit| hit.entry.id == "m2"));
    let ws_b_hits = store.retrieve("deploy retry", &policy, "ws_b", "s9", 2_000);
    assert!(
        ws_b_hits
            .iter()
            .all(|hit| hit.entry.scope == MemoryScope::Global)
    );
    let mut no_global = policy.clone();
    no_global.allowed_scopes.remove(&MemoryScope::Global);
    assert_eq!(
        store
            .retrieve("deploy", &no_global, "ws_b", "s9", 2_000)
            .len(),
        0
    );
    let session_only_other = store.retrieve("deploy retry", &policy, "ws_a", "s2", 2_000);
    assert!(session_only_other.iter().all(|hit| hit.entry.id != "m1"));

    let mut disabled = policy.clone();
    disabled.enabled = false;
    assert_eq!(
        store
            .retrieve("deploy", &disabled, "ws_a", "s1", 2_000)
            .len(),
        0
    );
    let mut provenance_bad = memory_entry(
        "bad",
        MemoryScope::Workspace,
        Some("ws_a"),
        None,
        "bad confidence",
    );
    provenance_bad.provenance.confidence = 101;
    assert!(matches!(
        store.remember(provenance_bad, &policy, 1_000),
        Err(MemoryError::InvalidEntry(_))
    ));
    let cleared = store.clear(MemoryScope::Workspace, Some("ws_a"), None);
    assert!(cleared >= 2);
    assert!(
        store
            .retrieve("deploy", &policy, "ws_a", "s1", 2_000)
            .iter()
            .all(|hit| hit.entry.scope != MemoryScope::Workspace)
    );
}

#[test]
fn memory_eval_shows_recall_improvement_and_disable_clear_no_leak() {
    let mut store = MemoryStore::new();
    let mut policy = MemoryPolicy {
        enabled: false,
        allowed_scopes: BTreeSet::from([MemoryScope::Workspace]),
        max_entries: 2,
        retention_days: Some(30),
        ..MemoryPolicy::default()
    };
    let query = "release rollback checklist";
    let baseline = store.retrieve(query, &policy, "ws", "s", 10_000);
    assert_eq!(baseline.len(), 0);
    policy.enabled = true;
    let mut entry = memory_entry(
        "release",
        MemoryScope::Workspace,
        Some("ws"),
        None,
        "release rollback checklist verified",
    );
    entry.provenance.created_at_ms = 5_000;
    store
        .remember(entry, &policy, 10_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "release memory"));
    let with_memory = store.retrieve(query, &policy, "ws", "s", 10_000);
    assert_eq!(with_memory.len(), 1);
    assert_eq!(with_memory[0].entry.provenance.confidence, 85);
    assert_eq!(with_memory[0].entry.provenance.seq, 7);

    let too_old = memory_entry(
        "old",
        MemoryScope::Workspace,
        Some("ws"),
        None,
        "old memory",
    );
    let mut old_entry = too_old;
    old_entry.provenance.created_at_ms = 0;
    let old = MemoryError::InvalidEntry(String::from("entry is older than retention policy"));
    assert_eq!(
        store
            .remember(old_entry, &policy, 10_000_000_000)
            .err()
            .unwrap_or_else(|| panic!("called unwrap_err on Ok")),
        old
    );

    let second = memory_entry(
        "second",
        MemoryScope::Workspace,
        Some("ws"),
        None,
        "second memory",
    );
    store
        .remember(second.clone(), &policy, 10_000)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "second"));
    let third = memory_entry(
        "third",
        MemoryScope::Workspace,
        Some("ws"),
        None,
        "third memory",
    );
    assert_eq!(
        store
            .remember(third, &policy, 10_000)
            .err()
            .unwrap_or_else(|| panic!("called unwrap_err on Ok")),
        MemoryError::Capacity
    );
    assert!(store.remember(second, &policy, 10_000).is_ok());

    policy.enabled = false;
    assert_eq!(store.retrieve(query, &policy, "ws", "s", 10_000).len(), 0);
    policy.enabled = true;
    assert_eq!(store.retrieve(query, &policy, "ws", "s", 10_000).len(), 1);
    assert!(store.delete("second"));
    assert_eq!(store.clear(MemoryScope::Workspace, Some("ws"), None), 1);
    assert_eq!(store.retrieve(query, &policy, "ws", "s", 10_000).len(), 0);
    assert!(!store.delete("release"));
}

fn assert_backfill_redaction(index: &SessionSearchIndex, filter: &SearchFilter) {
    let json = index
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "index json"));
    assert!(!json.contains("sk-backfill-secret"));
    assert_eq!(
        index
            .search(
                "backfill",
                &SearchFilter {
                    include_redacted: true,
                    ..filter.clone()
                }
            )
            .len(),
        0
    );
    let hits_meta = index.search(
        "prompt",
        &SearchFilter {
            include_redacted: true,
            ..filter.clone()
        },
    );
    assert_eq!(hits_meta.len(), 1);
}

#[test]
fn search_index_backfills_from_real_event_log() {
    use replen_base::replen_core::{RunId, SessionId};
    use replen_base::replen_events::{Actor, EventDraft, Payload, Timestamp};
    use replen_base::replen_store::Store;

    let session = SessionId::parse("sess_0000000000000000000000000d")
        .unwrap_or_else(|error| panic!("{}: {error:?}", "session id"));
    let run = RunId::generate();
    let mut store =
        Store::open_in_memory().unwrap_or_else(|error| panic!("{}: {error:?}", "store"));
    let created = EventDraft::new(
        Timestamp::from_millis(1_000),
        Actor::User,
        Payload::SessionCreated {
            session,
            title: String::from("Parser investigation"),
        },
    );
    let created_receipt = store
        .append(&created)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "create"));
    let prompt = EventDraft::new(
        Timestamp::from_millis(2_000),
        Actor::User,
        Payload::PromptSubmitted {
            session,
            run,
            text: String::from("fix parser streaming bug"),
        },
    )
    .caused_by(created_receipt.seq);
    let prompt_receipt = store
        .append(&prompt)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "prompt"));
    let tool = EventDraft::new(
        Timestamp::from_millis(3_000),
        Actor::Tool {
            tool: String::from("cargo"),
        },
        Payload::ToolCallFinished {
            run,
            tool: String::from("cargo"),
            ok: true,
            summary: String::from("cargo test parser passed"),
        },
    )
    .caused_by(prompt_receipt.seq);
    let tool_receipt = store
        .append(&tool)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "tool"));
    let secret = EventDraft::new(
        Timestamp::from_millis(4_000),
        Actor::User,
        Payload::PromptSubmitted {
            session,
            run,
            text: String::from("parser token sk-backfill-secret"),
        },
    )
    .caused_by(tool_receipt.seq);
    store
        .append(&secret)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "secret prompt"));
    let mut index = SessionSearchIndex::new();
    let count = index
        .backfill_store("ws_log", &session.to_string(), &store, Some("complete"))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "backfill"));
    assert_eq!(count, 4);
    let mut filter = SearchFilter::for_workspace("ws_log");
    filter.session_id = Some(session.to_string());
    let hits = index.search("parser", &filter);
    assert_eq!(hits.len(), 3);
    assert!(hits.iter().any(|hit| hit.kind == "session"));
    assert!(hits.iter().any(|hit| hit.kind == "prompt"));
    assert!(
        hits.iter()
            .any(|hit| hit.kind == "tool_call" && hit.tool.as_deref() == Some("cargo"))
    );
    assert!(hits[0].timestamp_ms >= 2_000);
    assert_backfill_redaction(&index, &filter);
}

#[test]
fn search_index_recall_and_retention_pruning_are_deterministic() {
    let mut index = SessionSearchIndex::new();
    for number in 0..100_u64 {
        let session = format!("noise{number}");
        index
            .upsert(doc("ws", &session, 1, 100, "prompt", "parser only noise"))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "noise"));
    }
    for number in 0..3_u64 {
        let session = format!("relevant{number}");
        index
            .upsert(doc(
                "ws",
                &session,
                1,
                1_000 + number,
                "prompt",
                "zephyr parser retry exact fix",
            ))
            .unwrap_or_else(|error| panic!("{}: {error:?}", "relevant"));
    }
    let filter = SearchFilter::for_workspace("ws");
    let hits = index.search("zephyr parser retry", &filter);
    assert_eq!(hits.len(), 3);
    let sessions: Vec<&str> = hits.iter().map(|hit| hit.session_id.as_str()).collect();
    assert!(sessions.contains(&"relevant0"));
    assert!(sessions.contains(&"relevant1"));
    assert!(sessions.contains(&"relevant2"));
    assert!(hits.iter().all(|hit| hit.score >= 30));

    let mut old = doc("ws", "old", 1, 50, "prompt", "retained zephyr parser retry");
    old.timestamp_ms = 50;
    index
        .upsert(old)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "old doc"));
    index
        .upsert(doc(
            "ws",
            "new",
            1,
            5_000,
            "prompt",
            "retained zephyr parser retry",
        ))
        .unwrap_or_else(|error| panic!("{}: {error:?}", "new doc"));
    assert_eq!(index.prune_before(1_000), 101);
    assert_eq!(index.search("retry", &filter).len(), 4);
    assert!(
        index
            .search("retry", &filter)
            .iter()
            .all(|hit| hit.session_id != "old")
    );
}
