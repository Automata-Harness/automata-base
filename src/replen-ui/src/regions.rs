// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stable displayed-region catalog and default region document.
//!
//! Every non-protected visible region has a stable id, an owner and a default
//! node definition in the shared region document. Adapters (TUI, Web, GUI)
//! consume these definitions and accept a plugin document that replaces a
//! region by id or appends a new node. Protected authority regions live only
//! in the host and are listed here explicitly so the shared validator rejects
//! any plugin attempt to claim them.

use std::collections::BTreeMap;

use serde_json::{Value, json};

use crate::replen_ui::document::{
    DOCUMENT_SCHEMA_VERSION, DocumentError, Intrinsic, ResolvedNode, SurfaceFeatures, UiDocument,
    UiNode, UiSurface,
};

/// The header / top bar region.
pub const HEADER: &str = "header";
/// Session tab strip region.
pub const SESSION_TABS: &str = "session_tabs";
/// Session tab hover card region.
pub const SESSION_TAB_HOVER: &str = "session_tab_hover";
/// Sidebar container region.
pub const SIDEBAR: &str = "sidebar";
/// Sidebar panel/content region.
pub const SIDEBAR_PANEL: &str = "sidebar_panel";
/// Conversation transcript region.
pub const TRANSCRIPT: &str = "transcript";
/// View switcher tab strip region.
pub const VIEW_TABS: &str = "view_tabs";
/// Message composer region.
pub const COMPOSER: &str = "composer";
/// Footer / key-hint region.
pub const FOOTER: &str = "footer";
/// Modal overlay region.
pub const MODAL: &str = "modal";
/// Picker overlay region.
pub const PICKER: &str = "picker";
/// Command palette region.
pub const PALETTE: &str = "palette";
/// Toast / status notification region.
pub const TOASTS: &str = "toasts";

/// Protected authority region ids: host-rendered, never plugin definitions.
pub const PERMISSION_PROMPT: &str = "permission.prompt";
/// Protected trust decision region.
pub const TRUST_REQUEST: &str = "trust.request";
/// Protected auth prompt region.
pub const AUTH_PROMPT: &str = "auth.prompt";
/// Protected policy denial region.
pub const POLICY_DENIAL: &str = "policy.denial";
/// Protected audit warning region.
pub const AUDIT_WARNING: &str = "audit.warning";
/// Protected plugin consent region.
pub const PLUGIN_CONSENT: &str = "plugin.consent";

/// One displayed region in the shared catalog.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegionSpec {
    /// Stable DOM/document id and hit-map region name.
    pub id: &'static str,
    /// Ownership: `plugin:replen-ui` or `host`.
    pub owner: &'static str,
    /// Whether host-only authority rendering is required.
    pub protected: bool,
    /// Default intrinsic kind.
    pub kind: Intrinsic,
    /// Surfaces that ship an adapter path for this region.
    pub surfaces: &'static [UiSurface],
    /// Explicit limitation, when any; protected regions are host-only.
    pub limitation: &'static str,
    /// Short catalog description.
    pub description: &'static str,
}

const ALL_SURFACES: &[UiSurface] = &[UiSurface::Tui, UiSurface::Web, UiSurface::Gui];
const HOST_ONLY: &str = "protected: host-rendered only; no plugin override path";

/// Non-protected displayed regions, in stable order.
pub const DISPLAYED_REGIONS: &[RegionSpec] = &[
    RegionSpec {
        id: HEADER,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Box,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "header and top-bar chrome",
    },
    RegionSpec {
        id: SESSION_TABS,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::TabStrip,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "session tab strip",
    },
    RegionSpec {
        id: SESSION_TAB_HOVER,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::HoverCard,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "session tab hover card",
    },
    RegionSpec {
        id: SIDEBAR,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::List,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "sidebar container and session list",
    },
    RegionSpec {
        id: SIDEBAR_PANEL,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Card,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "sidebar panel contributions",
    },
    RegionSpec {
        id: TRANSCRIPT,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Stack,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "conversation transcript",
    },
    RegionSpec {
        id: VIEW_TABS,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::TabStrip,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "view tabs",
    },
    RegionSpec {
        id: COMPOSER,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Box,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "message composer and attachments",
    },
    RegionSpec {
        id: FOOTER,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Text,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "footer key hints and status",
    },
    RegionSpec {
        id: MODAL,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Modal,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "non-protected modal shell",
    },
    RegionSpec {
        id: PICKER,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::List,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "model/theme/skin picker",
    },
    RegionSpec {
        id: PALETTE,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::List,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "command palette",
    },
    RegionSpec {
        id: TOASTS,
        owner: "plugin:replen-ui",
        protected: false,
        kind: Intrinsic::Toast,
        surfaces: ALL_SURFACES,
        limitation: "",
        description: "status and notice toasts",
    },
];

/// Protected authority regions, host-owned and never overridable.
pub const PROTECTED_REGIONS: &[RegionSpec] = &[
    RegionSpec {
        id: PERMISSION_PROMPT,
        owner: "host",
        protected: true,
        kind: Intrinsic::Modal,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "permission ask and answer controls",
    },
    RegionSpec {
        id: TRUST_REQUEST,
        owner: "host",
        protected: true,
        kind: Intrinsic::Card,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "checkout trust requests and decisions",
    },
    RegionSpec {
        id: AUTH_PROMPT,
        owner: "host",
        protected: true,
        kind: Intrinsic::Input,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "provider auth and credential entry",
    },
    RegionSpec {
        id: POLICY_DENIAL,
        owner: "host",
        protected: true,
        kind: Intrinsic::Text,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "managed policy or permission denial banner",
    },
    RegionSpec {
        id: AUDIT_WARNING,
        owner: "host",
        protected: true,
        kind: Intrinsic::Toast,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "audit acknowledgement warning",
    },
    RegionSpec {
        id: PLUGIN_CONSENT,
        owner: "host",
        protected: true,
        kind: Intrinsic::Card,
        surfaces: &[],
        limitation: HOST_ONLY,
        description: "plugin consent and disable controls",
    },
];

/// Stable ids of all non-protected displayed regions.
pub const REGION_IDS: [&str; 13] = [
    HEADER,
    SESSION_TABS,
    SESSION_TAB_HOVER,
    SIDEBAR,
    SIDEBAR_PANEL,
    TRANSCRIPT,
    VIEW_TABS,
    COMPOSER,
    FOOTER,
    MODAL,
    PICKER,
    PALETTE,
    TOASTS,
];

/// Default region document fixture source.
pub const DEFAULT_DOCUMENT_JSON: &str = include_str!("../fixtures/documents/regions_v1.json");

/// Look up a non-protected or protected region by stable id.
#[must_use]
pub fn region(id: &str) -> Option<&'static RegionSpec> {
    DISPLAYED_REGIONS
        .iter()
        .chain(PROTECTED_REGIONS)
        .find(|spec| spec.id == id)
}

/// Whether an id is a protected host-only region id.
#[must_use]
pub fn is_protected(id: &str) -> bool {
    PROTECTED_REGIONS.iter().any(|spec| spec.id == id)
}

/// Parse the default region document.
///
/// # Errors
///
/// Returns a document diagnostic if the fixture is invalid.
pub fn default_document() -> Result<UiDocument, DocumentError> {
    UiDocument::parse_str(DEFAULT_DOCUMENT_JSON)
}

/// Build a validated document from a plugin region-node array.
///
/// Each array item has the shape of `UiNode`; protected ids, unknown
/// fields, invalid intrinsics and limits are rejected with the shared
/// document diagnostic codes.
///
/// # Errors
///
/// Returns a document diagnostic when the value is not an array of valid nodes.
pub fn overlay_from_nodes(nodes: &Value) -> Result<UiDocument, DocumentError> {
    let Some(items) = nodes.as_array() else {
        return Err(DocumentError::InvalidField {
            path: String::from("$"),
            field: String::from("regions"),
            reason: String::from("regions must be an array of region node definitions"),
        });
    };
    let value = json!({
        "schema_version": DOCUMENT_SCHEMA_VERSION,
        "root": {
            "id": "surface.region-overlay",
            "kind": "stack",
            "title": "Region overlay",
            "children": items,
        }
    });
    UiDocument::parse_value(&value)
}

/// Result of merging a plugin overlay over the default region document.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionMerge {
    /// Merged validated document.
    pub document: UiDocument,
    /// Existing region ids replaced by the overlay, in overlay order.
    pub replaced: Vec<String>,
    /// Newly appended node ids, in overlay order.
    pub appended: Vec<String>,
}

impl RegionMerge {
    /// Whether the overlay changed the default document.
    #[must_use]
    pub const fn changed(&self) -> bool {
        !self.replaced.is_empty() || !self.appended.is_empty()
    }

    /// Merged node for one region id.
    #[must_use]
    pub fn node(&self, id: &str) -> Option<&UiNode> {
        self.document.root.find(id)
    }
}

/// Merge one validated overlay over the default region document.
///
/// A top-level node whose id matches a catalog region replaces that default
/// definition; any other id is appended to the root. Protected region ids are
/// refused by the shared validator before merge.
///
/// # Errors
///
/// Returns a document diagnostic if either document is invalid or the merged
/// document violates limits.
pub fn merge_overlay(overlay: &UiDocument) -> Result<RegionMerge, DocumentError> {
    let base = default_document()?;
    merge_over_document(&base, overlay)
}

/// Merge an overlay over a caller-provided base region document.
///
/// # Errors
///
/// Returns a document diagnostic if either document is invalid or the merged
/// document violates limits.
pub fn merge_over_document(
    base: &UiDocument,
    overlay: &UiDocument,
) -> Result<RegionMerge, DocumentError> {
    base.validate()?;
    overlay.validate()?;
    let overlay_nodes: Vec<UiNode> = if overlay.root.id == "surface.region-overlay" {
        overlay.root.children.clone()
    } else if region(&overlay.root.id).is_some() {
        vec![overlay.root.clone()]
    } else {
        overlay.root.children.clone()
    };
    let mut children = base.root.children.clone();
    let mut replaced = Vec::new();
    let mut appended = Vec::new();
    for node in overlay_nodes {
        if let Some(spec) = region(&node.id)
            && spec.protected
        {
            return Err(DocumentError::ProtectedRegion {
                path: String::from("root"),
                id: node.id,
                reason: String::from("protected authority regions are host-rendered"),
            });
        }
        if let Some(index) = children.iter().position(|child| child.id == node.id) {
            children[index] = node.clone();
            replaced.push(node.id);
        } else {
            children.push(node);
            appended.push(appended_id_last(&children));
        }
    }
    let mut root = base.root.clone();
    root.children = children;
    let document = UiDocument {
        schema_version: base.schema_version,
        root,
    };
    document.validate()?;
    Ok(RegionMerge {
        document,
        replaced,
        appended,
    })
}

fn appended_id_last(children: &[UiNode]) -> String {
    children.last().map_or_default(|node| node.id.clone())
}

/// Extract the visible text/title map from a resolved document by node id.
#[must_use]
pub fn resolved_text_map(
    resolved: &crate::replen_ui::document::ResolvedDocument,
) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    collect_resolved_text(&resolved.root, &mut map);
    map
}

fn collect_resolved_text(node: &ResolvedNode, map: &mut BTreeMap<String, String>) {
    match node {
        ResolvedNode::Fallback { id, text, .. } => {
            map.insert(id.clone(), text.clone());
        }
        ResolvedNode::Rendered {
            id,
            text,
            title,
            children,
            ..
        } => {
            let value = text.clone().or_else(|| title.clone()).unwrap_or_default();
            map.insert(id.clone(), value);
            for child in children {
                collect_resolved_text(child, map);
            }
        }
    }
}

/// Resolve a merged region document for one surface.
///
/// # Errors
///
/// Returns a document diagnostic if the document or snapshot resolution fails.
pub fn resolve_merged_for_surface(
    merge: &RegionMerge,
    snapshot: &Value,
    surface: UiSurface,
) -> Result<crate::replen_ui::document::ResolvedDocument, DocumentError> {
    let features = SurfaceFeatures::new(surface);
    merge.document.resolve(snapshot, &features)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::replen_ui::document::fixtures;

    #[test]
    fn catalog_lists_every_region_with_unique_ids_and_default_definition()
    -> Result<(), DocumentError> {
        let default = default_document()?;
        let mut ids: Vec<&str> = DISPLAYED_REGIONS.iter().map(|spec| spec.id).collect();
        let total = ids.len();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), total, "region ids must be unique");
        assert_eq!(total, 13);
        for spec in DISPLAYED_REGIONS {
            assert_eq!(spec.owner, "plugin:replen-ui");
            assert!(!spec.protected);
            assert!(!spec.limitation.contains("host-rendered"));
            assert!(spec.surfaces.contains(&UiSurface::Tui));
            assert!(spec.surfaces.contains(&UiSurface::Web));
            assert!(spec.surfaces.contains(&UiSurface::Gui));
            let node = default
                .root
                .find(spec.id)
                .unwrap_or_else(|| panic!("{}", "default region node"));
            assert_eq!(node.kind, spec.kind, "{} kind mismatch", spec.id);
            assert_eq!(
                node.hints.get("plugin.owner").map(String::as_str),
                Some("replen-ui"),
                "{} owner hint",
                spec.id
            );
        }
        for spec in PROTECTED_REGIONS {
            assert_eq!(spec.owner, "host");
            assert!(spec.protected);
            assert_eq!(spec.surfaces, []);
            assert!(spec.limitation.contains("protected"));
            assert!(default.root.find(spec.id).is_none());
        }
        Ok(())
    }

    #[test]
    fn protected_region_ids_are_refused_by_the_shared_validator() {
        for spec in PROTECTED_REGIONS {
            assert!(is_protected(spec.id));
            assert!(region(spec.id).is_some_and(|found| found.protected));
            let bad = json!({
                "schema_version": 1,
                "root": {
                    "id": spec.id,
                    "kind": "modal",
                    "text": "claimed"
                }
            });
            let error = UiDocument::parse_value(&bad)
                .err()
                .unwrap_or_else(|| panic!("{}", "protected id refused"));
            assert_eq!(error.code(), "document.protected_region", "{}", spec.id);
        }
    }

    #[test]
    fn overlay_replaces_and_appends_and_rejects_bad_shapes() -> Result<(), DocumentError> {
        let nodes = json!([
            {
                "id": "header",
                "kind": "box",
                "title": "Plugin header",
                "text": "Header from plugin",
                "fallback": "Header"
            },
            {
                "id": "plugin.extra",
                "kind": "text",
                "text": "Extra region"
            }
        ]);
        let overlay = overlay_from_nodes(&nodes)?;
        let merge = merge_overlay(&overlay)?;
        assert_eq!(merge.replaced, vec![String::from("header")]);
        assert_eq!(merge.appended, vec![String::from("plugin.extra")]);
        assert_eq!(
            merge.node("header").and_then(|node| node.text.as_deref()),
            Some("Header from plugin")
        );
        assert!(merge.node("plugin.extra").is_some());
        assert!(
            merge
                .node("footer")
                .is_some_and(|node| node.text.as_deref() == Some("Footer region")),
            "untouched defaults remain"
        );
        assert!(overlay_from_nodes(&json!({"not": "array"})).is_err());
        let protected = overlay_from_nodes(&json!([
            {"id": "policy.denial", "kind": "text", "text": "allowed?"}
        ]));
        let error = protected
            .err()
            .unwrap_or_else(|| panic!("{}", "protected overlay refused"));
        assert_eq!(error.code(), "document.protected_region");
        Ok(())
    }

    #[test]
    fn default_region_document_resolves_on_all_adapters_without_fallback()
    -> Result<(), DocumentError> {
        let document = default_document()?;
        let snapshot = json!({
            "sessions": [{"id": "s1", "title": "One", "active": true}],
            "open_sessions": [{"id": "s1", "title": "One", "status": "idle", "active": true}]
        });
        for surface in ALL_SURFACES {
            let resolved = document.resolve(&snapshot, &SurfaceFeatures::new(*surface))?;
            assert_eq!(resolved.fallback_count(), 0, "{surface:?}");
            let map = resolved_text_map(&resolved);
            for id in REGION_IDS {
                assert!(map.contains_key(id), "{surface:?} missing {id}");
            }
        }
        let normal = UiDocument::parse_str(fixtures::RESPONSIVE_PANELS)?;
        let resolved = normal.resolve(&snapshot, &SurfaceFeatures::new(UiSurface::Web))?;
        assert!(resolved.fallback_count() <= 1);
        Ok(())
    }
}
