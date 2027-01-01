// SPDX-License-Identifier: MIT OR Apache-2.0
use replen_base::replen_ui::document::{
    ActionId, BindingSource, DOCUMENT_SCHEMA_VERSION, DocumentError, Intrinsic, UiDocument, UiNode,
    UiSurface, fixtures,
};
use serde_json::{Value, json};

fn code(result: Result<UiDocument, DocumentError>) -> &'static str {
    match result {
        Ok(_) => "ok",
        Err(error) => error.code(),
    }
}

fn raw_node(depth: usize) -> Value {
    if depth == 0 {
        return json!({"id": "leaf", "kind": "text", "text": "leaf"});
    }
    json!({
        "id": format!("node-{depth}"),
        "kind": "stack",
        "children": [raw_node(depth - 1)]
    })
}

#[test]
fn valid_documents_round_trip_and_report_metadata() {
    let document = UiDocument::parse_str(fixtures::SESSION_TABS)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "valid fixture"));
    assert_eq!(document.schema_version, DOCUMENT_SCHEMA_VERSION);
    assert_eq!(document.root.id, "workspace.tabs");
    assert_eq!(document.root.kind, Intrinsic::TabStrip);
    let serialized = document
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "serialize"));
    let reparsed = UiDocument::parse_str(&serialized)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "round trip"));
    assert_eq!(document, reparsed);

    let cross = UiDocument::parse_str(fixtures::CROSS_SURFACE)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "cross surface"));
    assert_eq!(cross.root.kind, Intrinsic::Stack);
    assert!(cross.validate().is_ok());

    let responsive = UiDocument::parse_str(fixtures::RESPONSIVE_PANELS)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "responsive panels"));
    assert_eq!(responsive.root.id, "surface.panels");
    assert_eq!(
        responsive
            .root
            .find("session_tabs")
            .unwrap_or_else(|| panic!("{}", "tabs"))
            .kind,
        Intrinsic::TabStrip
    );
    assert_eq!(
        responsive
            .root
            .find("session_tab_hover")
            .unwrap_or_else(|| panic!("{}", "hover"))
            .kind,
        Intrinsic::HoverCard
    );
}

#[test]
fn responsive_panels_resolve_tab_and_hover_items_per_surface() {
    let document = UiDocument::parse_str(fixtures::RESPONSIVE_PANELS)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "responsive"));
    let snapshot = json!({
        "open_sessions": [
            {"id": "a", "title": "First", "status": "complete", "active": false},
            {"id": "b", "title": "Review", "status": "permission", "active": true}
        ],
        "sessions": [
            {"id": "a", "title": "First", "status": "complete", "active": false},
            {"id": "b", "title": "Review", "status": "permission", "active": true}
        ],
        "workspace": {"name": "replen"}
    });
    for surface in UiSurface::ALL {
        let resolved = document
            .resolve(
                &snapshot,
                &replen_base::replen_ui::document::SurfaceFeatures::new(surface),
            )
            .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve responsive"));
        assert_eq!(resolved.fallback_count(), 1);
        let replen_base::replen_ui::document::ResolvedNode::Rendered { children, .. } =
            resolved.root
        else {
            panic!("expected rendered root");
        };
        let replen_base::replen_ui::document::ResolvedNode::Rendered { items, .. } = &children[0]
        else {
            panic!("expected rendered tabs");
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].id, "a");
        assert_eq!(items[0].text, "First");
        assert!(!items[0].active);
        assert_eq!(items[1].id, "b");
        assert_eq!(items[1].text, "Review");
        assert!(items[1].active);
        let replen_base::replen_ui::document::ResolvedNode::Rendered { text, .. } = &children[1]
        else {
            panic!("expected rendered hover");
        };
        assert_eq!(text.as_deref(), Some("Review - permission"));
        assert!(children[3].is_fallback());
    }
    let limited = replen_base::replen_ui::document::SurfaceFeatures::new(UiSurface::Web)
        .without(Intrinsic::HoverCard);
    let resolved = document
        .resolve(&snapshot, &limited)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "limited resolve"));
    assert_eq!(resolved.fallback_count(), 2);
    let replen_base::replen_ui::document::ResolvedNode::Rendered { children, .. } = resolved.root
    else {
        panic!("expected rendered root");
    };
    assert!(children[1].is_fallback());
}

#[test]
fn negative_fixture_corpus_reports_named_diagnostics() {
    let cases = [
        (
            "unknown field",
            fixtures::INVALID_UNKNOWN_FIELD,
            "document.unknown_field",
        ),
        (
            "schema version",
            fixtures::INVALID_SCHEMA_VERSION,
            "document.unsupported_schema",
        ),
        (
            "binding traversal",
            fixtures::INVALID_BINDING_TRAVERSAL,
            "document.invalid_binding",
        ),
        (
            "protected region",
            fixtures::INVALID_PROTECTED_REGION,
            "document.protected_region",
        ),
    ];
    for (name, input, expected) in cases {
        let error = UiDocument::parse_str(input)
            .err()
            .unwrap_or_else(|| panic!("{}", name));
        assert_eq!(error.code(), expected, "{name}: {error}");
        assert!(!error.to_string().is_empty(), "{name} message");
    }
}

#[test]
fn schema_shape_and_closed_sets_are_enforced() {
    assert_eq!(
        code(UiDocument::parse_str(fixtures::INVALID_UNKNOWN_FIELD)),
        "document.unknown_field"
    );
    assert_eq!(
        code(UiDocument::parse_str(fixtures::INVALID_SCHEMA_VERSION)),
        "document.unsupported_schema"
    );
    let bad_action = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "button", "action": "run_script"}
    }));
    assert_eq!(code(bad_action), "document.invalid_action");
    let bad_kind = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "script"}
    }));
    assert_eq!(code(bad_kind), "document.invalid_intrinsic");
    let bad_hint = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "stack", "hints": {"raw": "value"}}
    }));
    assert_eq!(code(bad_hint), "document.invalid_field");
    let bad_json = UiDocument::parse_str("{not json");
    assert_eq!(code(bad_json), "document.invalid_json");
    let too_large = UiDocument::parse_str(&" ".repeat(70_000));
    assert_eq!(code(too_large), "document.too_large");
}

#[test]
fn limits_cover_depth_nodes_text_and_duplicates() {
    let depth = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": raw_node(17)
    }));
    assert_eq!(code(depth.clone()), "document.limit_exceeded");
    assert!(
        depth
            .err()
            .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
            .to_string()
            .contains("depth")
    );

    let mut children = Vec::new();
    for index in 0..260 {
        children.push(json!({"id": format!("child-{index}"), "kind": "text"}));
    }
    let nodes = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "stack", "children": children}
    }));
    assert_eq!(code(nodes.clone()), "document.limit_exceeded");
    assert!(
        nodes
            .err()
            .unwrap_or_else(|| panic!("called unwrap_err on Ok"))
            .to_string()
            .contains("nodes")
    );

    let long_text = "x".repeat(9_000);
    let text = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "text": long_text}
    }));
    assert_eq!(code(text), "document.limit_exceeded");

    let duplicate = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "same", "kind": "stack", "children": [
            {"id": "same", "kind": "text"}
        ]}
    }));
    assert_eq!(code(duplicate), "document.duplicate_id");
}

#[test]
fn bindings_reject_unsafe_sources_fields_formats_and_conditions() {
    let bad_source = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {"source": "environment"}}
    }));
    assert_eq!(code(bad_source), "document.invalid_binding");
    let bad_field = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {"source": "workspace", "field": "secret.key"}}
    }));
    assert_eq!(code(bad_field), "document.invalid_binding");
    let bad_format = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {
            "source": "sessions",
            "format": "{title:>10}"
        }}
    }));
    assert_eq!(code(bad_format), "document.invalid_binding");
    let too_many_formats = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {
            "source": "sessions",
            "format": "{title}{title}{title}{title}{title}"
        }}
    }));
    assert_eq!(code(too_many_formats), "document.invalid_binding");
    let bad_condition = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {
            "source": "sessions",
            "when": {"field": "active"}
        }}
    }));
    assert_eq!(code(bad_condition), "document.invalid_binding");
    let bad_take = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {"source": "sessions", "take": 0}}
    }));
    assert_eq!(code(bad_take), "document.invalid_binding");
    let bad_filter = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {
            "source": "sessions",
            "filter": {"title": {"nested": true}}
        }}
    }));
    assert_eq!(code(bad_filter), "document.invalid_binding");
    let missing_source = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "root", "kind": "text", "bind": {"field": "title"}}
    }));
    assert_eq!(code(missing_source), "document.invalid_binding");
}

#[test]
fn protected_regions_and_authority_actions_are_refused() {
    let protected = UiDocument::parse_str(fixtures::INVALID_PROTECTED_REGION);
    assert_eq!(code(protected), "document.protected_region");
    for id in [
        "trust.prompt",
        "credentials.form",
        "host-rename",
        "policy.screen",
    ] {
        let result = UiDocument::parse_value(&json!({
            "schema_version": 1,
            "root": {"id": id, "kind": "card"}
        }));
        assert_eq!(code(result), "document.protected_region", "{id}");
    }
    let action = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "ordinary.button", "kind": "button", "action": "permission_answer"}
    }));
    assert_eq!(code(action), "document.protected_region");
    assert_eq!(
        ActionId::parse("close_session_tab"),
        Some(ActionId::CloseSessionTab)
    );
    assert!(ActionId::PermissionAnswer.is_protected_authority());
    assert_eq!(
        BindingSource::parse("open_sessions"),
        Some(BindingSource::OpenSessions)
    );
    let spoof_action = UiDocument::parse_str(fixtures::INVALID_PROTECTED_ACTION);
    assert_eq!(code(spoof_action), "document.protected_region");
    let spoof_label = UiDocument::parse_str(fixtures::INVALID_PROTECTED_LABEL);
    assert_eq!(code(spoof_label), "document.protected_region");
    let format_abuse = UiDocument::parse_str(fixtures::INVALID_FORMAT_ABUSE);
    assert_eq!(code(format_abuse), "document.invalid_field");
    for id in [
        "audit.warning",
        "secret.input",
        "consent.panel",
        "plugins.disable",
        "auth.screen",
        "warning.banner",
    ] {
        let result = UiDocument::parse_value(&json!({
            "schema_version": 1,
            "root": {"id": id, "kind": "banner"}
        }));
        assert_eq!(code(result), "document.protected_region", "{id}");
    }
    for action in [
        "approval_answer",
        "approval_decision",
        "trust_decision",
        "auth_answer",
        "secret_input",
        "plugin_consent",
        "plugin_disable",
        "audit_acknowledge",
        "policy_override",
    ] {
        let result = UiDocument::parse_value(&json!({
            "schema_version": 1,
            "root": {"id": "ordinary.button", "kind": "button", "action": action}
        }));
        assert_eq!(code(result), "document.protected_region", "{action}");
    }
    let huge_geometry = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "ordinary.card", "kind": "card", "props": {"width": 9_999_999}}
    }));
    assert_eq!(code(huge_geometry), "document.invalid_field");
    let bidi = UiDocument::parse_value(&json!({
        "schema_version": 1,
        "root": {"id": "ordinary.card", "kind": "card", "text": "safe\u{202e}text"}
    }));
    assert_eq!(code(bidi), "document.invalid_field");
}

#[test]
fn bindings_resolve_collections_conditions_and_formats() {
    let document = UiDocument::parse_str(fixtures::SESSION_TABS)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "valid"));
    let snapshot = json!({
        "workspace": {"name": "replen", "path": "/workspace/replen"},
        "open_sessions": [
            {"id": "a", "title": "First", "status": "complete", "active": false},
            {"id": "b", "title": "Review parser patch", "status": "permission", "active": true}
        ],
        "sessions": [
            {"id": "a", "title": "First", "active": false},
            {"id": "b", "title": "Review", "active": true}
        ]
    });
    let root_bind = document
        .root
        .bind
        .as_ref()
        .unwrap_or_else(|| panic!("{}", "root binding"));
    assert_eq!(
        root_bind.format_value(&snapshot).as_deref(),
        Some("Review parser patch")
    );
    assert_eq!(root_bind.resolve_items(&snapshot).len(), 1);
    let hover = document
        .root
        .find("session.hover")
        .unwrap_or_else(|| panic!("{}", "hover"));
    assert_eq!(
        hover
            .bind
            .as_ref()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .format_value(&snapshot)
            .as_deref(),
        Some("Review parser patch - permission")
    );
    let list = document
        .root
        .find("session.list")
        .unwrap_or_else(|| panic!("{}", "list"));
    assert_eq!(
        list.bind
            .as_ref()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .resolve_items(&snapshot)
            .len(),
        1
    );

    let cross = UiDocument::parse_str(fixtures::CROSS_SURFACE)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "cross"));
    let heading = cross
        .root
        .find("surface.heading")
        .unwrap_or_else(|| panic!("{}", "heading"));
    assert_eq!(
        heading
            .bind
            .as_ref()
            .unwrap_or_else(|| panic!("called unwrap on None"))
            .format_value(&snapshot)
            .as_deref(),
        Some("replen")
    );
}

#[test]
fn capability_reports_and_fallbacks_are_explicit() {
    let document = UiDocument::parse_str(fixtures::CROSS_SURFACE)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "valid"));
    let snapshot = json!({"workspace": {"name": "replen"}});
    for surface in UiSurface::ALL {
        let features = replen_base::replen_ui::document::SurfaceFeatures::new(surface);
        let report = features.capability_report();
        assert_eq!(report.surface, surface);
        assert_eq!(report.schema_versions, vec![1]);
        assert!(report.supported.iter().any(|kind| kind == "tab-strip"));
        assert!(report.unsupported.contains(&String::from("scene-ref")));
        assert!(report.fallback);
        let resolved = document
            .resolve(&snapshot, &features)
            .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve"));
        assert_eq!(resolved.schema_version, 1);
        assert_eq!(resolved.surface, surface);
        assert_eq!(resolved.fallback_count(), 1);
        assert!(resolved.has_fallback());
        assert_eq!(resolved.diagnostics[0].path, "root.children[3]");
        assert_eq!(resolved.diagnostics[0].kind, Intrinsic::SceneRef);
        assert_eq!(resolved.diagnostics[0].text, "Embedded scene unavailable");
        let root = match resolved.root {
            replen_base::replen_ui::document::ResolvedNode::Rendered { children, .. } => children,
            replen_base::replen_ui::document::ResolvedNode::Fallback { text, .. } => {
                panic!("unexpected root fallback: {text}")
            }
        };
        assert!(root[3].is_fallback());
        assert_eq!(root[3].kind(), Intrinsic::SceneRef);
    }
    let no_tabs = replen_base::replen_ui::document::SurfaceFeatures::new(UiSurface::Tui)
        .without(Intrinsic::TabStrip);
    let resolved = document
        .resolve(&snapshot, &no_tabs)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "resolve fallback"));
    assert_eq!(resolved.fallback_count(), 2);
    assert!(resolved.diagnostics.iter().any(|item| {
        item.kind == Intrinsic::TabStrip && item.text == "[unsupported tab-strip]"
    }));
    let json = serde_json::to_value(&resolved)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "resolved json"));
    assert_eq!(json["root"]["status"], "rendered");
}

#[test]
fn programmatic_nodes_validate_and_all_intrinsics_are_closed() {
    let document = UiDocument {
        schema_version: 1,
        root: UiNode {
            id: "root".to_owned(),
            kind: Intrinsic::Stack,
            text: None,
            title: None,
            fallback: None,
            bind: None,
            action: None,
            hints: std::collections::BTreeMap::new(),
            props: std::collections::BTreeMap::new(),
            children: Intrinsic::ALL
                .into_iter()
                .enumerate()
                .map(|(index, kind)| UiNode {
                    id: format!("kind-{index}"),
                    kind,
                    text: None,
                    title: None,
                    fallback: Some(format!("fallback {index}")),
                    bind: None,
                    action: None,
                    hints: std::collections::BTreeMap::new(),
                    props: std::collections::BTreeMap::new(),
                    children: Vec::new(),
                })
                .collect(),
        },
    };
    document
        .validate()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "valid programmatic document"));
    let serialized = document
        .to_json()
        .unwrap_or_else(|error| panic!("{}: {error:?}", "serialize"));
    let parsed = UiDocument::parse_str(&serialized)
        .unwrap_or_else(|error| panic!("{}: {error:?}", "parse all intrinsics"));
    assert_eq!(parsed.root.children.len(), Intrinsic::ALL.len());
    let mut invalid = document;
    invalid.root.children[0].id = "bad id".to_owned();
    let error = invalid
        .validate()
        .err()
        .unwrap_or_else(|| panic!("{}", "bad id must fail"));
    assert_eq!(error.code(), "document.invalid_field");
}
