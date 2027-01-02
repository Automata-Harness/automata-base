# Displayed regions, bindings and migration matrix

The shared region catalog lives in `replen_ui::regions`. It is the single
inventory of displayed interface regions, the protected host-only rules, and
the default region document in
`replen-base/crates/replen-ui/fixtures/documents/regions_v1.json`. The
bundled Go `replen-ui` plugin exposes the same thirteen region definitions in
its `ui.control` document under `regions`; its design test fails if a region
is missing or a protected id appears.

## Region inventory

| stable id           | owner              | default definition                    | surfaces      | override path                                      | limitation                     |
| ------------------- | ------------------ | ------------------------------------- | ------------- | -------------------------------------------------- | ------------------------------ |
| `header`            | `plugin:replen-ui` | `box`, title "Header"                 | TUI, Web, GUI | replace by id / append                             | -                              |
| `session_tabs`      | `plugin:replen-ui` | `tab-strip`, title "Session tabs"     | TUI, Web, GUI | replace by id; TUI also maps `session_tabs` policy | -                              |
| `session_tab_hover` | `plugin:replen-ui` | `hover-card`, title "Session details" | TUI, Web, GUI | replace by id                                      | -                              |
| `sidebar`           | `plugin:replen-ui` | `list`, title "Sidebar"               | TUI, Web, GUI | replace by id                                      | -                              |
| `sidebar_panel`     | `plugin:replen-ui` | `card`, title "Sidebar panel"         | TUI, Web, GUI | replace by id / append                             | -                              |
| `transcript`        | `plugin:replen-ui` | `stack`, title "Transcript"           | TUI, Web, GUI | replace by id                                      | -                              |
| `view_tabs`         | `plugin:replen-ui` | `tab-strip`, title "View tabs"        | TUI, Web, GUI | replace by id                                      | -                              |
| `composer`          | `plugin:replen-ui` | `box`, title "Composer"               | TUI, Web, GUI | replace by id                                      | -                              |
| `footer`            | `plugin:replen-ui` | `text`, title "Footer"                | TUI, Web, GUI | replace by id                                      | -                              |
| `modal`             | `plugin:replen-ui` | `modal`, title "Modal"                | TUI, Web, GUI | replace by id                                      | non-protected modal shell only |
| `picker`            | `plugin:replen-ui` | `list`, title "Picker"                | TUI, Web, GUI | replace by id                                      | -                              |
| `palette`           | `plugin:replen-ui` | `list`, title "Command palette"       | TUI, Web, GUI | replace by id                                      | -                              |
| `toasts`            | `plugin:replen-ui` | `toast`, title "Toasts"               | TUI, Web, GUI | replace by id                                      | -                              |

Each non-protected region has a default node with a stable id, owner hint
(`plugin.owner = "replen-ui"`), accessible labels (`web.aria-label`,
`gui.aria-label`, `tui.label`) and explicit fallback text. A plugin document
replaces a region by supplying a top-level node with the same id, and appends
new nodes by supplying any other valid node id. The merged result is validated
again before any renderer sees it.

## Protected host-only regions

These regions are never part of a plugin or overlay document and are rejected
with `document.protected_region` if claimed. Their authority controls are
rendered by the host UI layer after the plugin region and cannot be covered,
spoofed or replaced by a document:

| stable id           | owner  | host composition                     |
| ------------------- | ------ | ------------------------------------ |
| `permission.prompt` | `host` | approval/permission controls         |
| `trust.request`     | `host` | checkout trust decisions             |
| `auth.prompt`       | `host` | provider auth and credential entry   |
| `policy.denial`     | `host` | managed policy and permission denial |
| `audit.warning`     | `host` | audit acknowledgement warnings       |
| `plugin.consent`    | `host` | plugin consent/disable controls      |

The existing protected segment deny list also refuses any plugin id containing
`permission`, `trust`, `policy`, `auth`, `credential`, `audit`, `consent` or
related authority words at any segment boundary.

## Binding and action catalog

Bindings read the closed snapshot sources `sessions`, `open_sessions`,
`workspace`, `context`, `transcript`, `sidebar`, `sidebar_panels` and
`plugin_projections`. Field paths are lowercase segments bounded to four
levels; filters are bounded to eight entries; format templates allow at most
four `{field}` tokens; `take` is bounded to 1..=16. Unknown sources, traversal
segments, malformed templates and over-limit values are refused with deterministic
`document.*` diagnostics.

Closed actions are `close_session_tab`, `new_session`, `select_session`,
`submit`, `cancel`, `permission_answer`, `rename_session`, `delete_session`,
`open_pane`, `dismiss`, `toggle`, `focus`, `scroll`, `expand` and
`collapse`. Host authority actions (`permission_answer`, `rename_session`,
`delete_session`) are refused inside plugin documents; raw protected action
names such as `trust_decision`, `auth_answer`, `plugin_consent` and
`policy_override` are refused before document parsing finishes.

## Migration matrix and fallback boundary

| surface | region document input                                                                                              | adapter behavior                                                                                                                                                                          | host fallback / protected boundary                                                                                                                |
| ------- | ------------------------------------------------------------------------------------------------------------------ | ----------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------- |
| TUI     | validated `regions` array or `ui_document` in plugin control; default bundled region document in `UiCatalogs`      | resolves overlay over default document, draws replacement/append title or text labels in the anchored region and reports every region id coverage                                         | built-in cell-grid composition remains the adapter fallback when no plugin document changes a region; protected authority regions stay host-drawn |
| Web     | `snapshot.ui_document` (shared `UiDocument`); test coverage executes the default region fixture and merged overlay | DOM adapter renders all 25 intrinsics with escaped text, roles/labels, keyboard-activatable buttons and capability metadata; all 13 region ids and replacement/append nodes appear in DOM | responsive panels default remains the bootstrap/fallback document; host permission/trust/auth controls stay in host DOM                           |
| GUI     | `snapshot.ui_document` resolved through `resolve_snapshot_ui_document`                                             | egui adapter renders every intrinsic with AccessKit labels/roles, theme role mapping and fallback; region fixture and overlay markers render in kittest                                   | default responsive panels bootstrap/fallback; host authority controls remain host-rendered after plugin regions                                   |

Hardcoded composition that remains is the adapter fallback for bootstrap or
invalid/missing plugin documents, plus the explicitly listed protected host
regions. No other visual region is outside the catalog: every rendered region
id is listed above, every non-protected region has a default definition in the
shared fixture and ui-panels document, and every surface test asserts that
replacing each region id or appending a new node changes adapter output (or
rejects an invalid/protected claim).

## Tests

- `replen-base`: `regions::tests` verifies catalog uniqueness, defaults,
  protected refusal, replace/append merge and resolution on TUI/Web/GUI.
- `replen-tui`: `region_catalog_has_default_and_override_output_for_every_region`
  replaces all 13 regions and appends a node, asserting buffer output changes;
  the control test rejects protected/invalid overlays atomically.
- Web: `shared_region_document_covers_every_region_and_overlay_changes_dom`
  asserts all region nodes, overrides, appended node and protected error in DOM.
- GUI: `shared_region_document_covers_every_region_and_overlay_changes_gui_resolution`
  resolves all regions, renders overrides/appends through egui/kittest and
  refuses protected claims.
- `replen-plugin-ui-panels/design`: `TestDefaultDocumentCarriesEveryDisplayedRegionDefinition`
  checks all 13 definitions and excludes protected ids.

## Terminal UI extension

The terminal-first rework adds terminal switcher/tabs, continuous terminal
transcript, semantic cells, replay/journal browser, observer badge and live
announcer as adapter chrome inside the existing `transcript`, `view_tabs` and
`header`/`composer` regions; it does not add protected regions or bypass the
document validation boundary. Observer mode is a host projection (server-refused),
not a plugin document option. The region catalog and protected authority list
remain unchanged; all 13 regions retain replace/append/override paths and fail-closed
protected-region checks.
