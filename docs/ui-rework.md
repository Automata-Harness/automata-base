# UI rework contract: terminal-first Web, TUI and GUI

Status: frozen design contract for T-30..T-37. Owner: opencode. Date:
2026-12-25. Baseline revision: umbrella dd3390f (base a69bcbc, daemon
a944aca, tui 17d868f, gui c4ff9ea).

## Design direction

Terminal-first, dense, calm instrument. The workspace is a set of live Python
and program terminals, each with a continuous transcript, explicit run
boundaries and semantic cells. A chat is a workspace of terminals, not a list
of REPL cells. Observer views are read-only by construction. The visual
language is Ayu Dark by default, with the existing theme catalog preserved; no
second theme system, no decorative gradient or glass effects, no card soup, no
unexplained icon-only controls. Model/terminal output is untrusted data:
sanitized, bounded and never injected back into model context.

Anti-generic guardrails:

- One accent role, semantic status roles and tabular numerics only.
- Every icon has a text label or accessible name; every action is reachable by
  keyboard.
- No hardcoded palette outside token adapters (replen-ui Rust theme and the
  Web CSS token adapter).
- Motion is functional (state transitions, focus, streaming) and disabled
  under reduced motion.
- Empty, loading, offline, reconnecting, permission-denied and error states are
  first-class states, not blank panels.

## Surface and state inventory

| Surface      | Views and surfaces                                                                                                                                                                                                                       | States                                                                                                                                                | Keyboard/mouse paths                                                                                                     | Known baseline gaps                                                                                                                                                 |
| ------------ | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- | ----------------------------------------------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Web/frontend | Session sidebar, terminal tabs/panes, transcript, semantic cells, inspector, command palette, search, settings, replay/journal browser, observer/share view, dialogs (rewind, attachments, permissions, operator question), theme picker | idle, running, exited, interrupted, terminated, unread, empty, loading, offline, reconnecting, error, read-only observer, permission denied, redacted | Tab/Shift+Tab focus, arrow list navigation, Enter/Escape, shortcut help, palette, touch targets; mouse focus/hover/click | Resolved by T-14/T-31/T-32: old sessions projected to terminal transcript, legacy cell blocks skipped when terminals exist; Web CSS token parity test added in T-31 |
| TUI          | Top tabs / left rail, sidebar sessions, terminal transcript and terminal switcher, semantic cells, inspector, replay/journal tab, palette, search, modals, theme/style picker, resize layout                                             | same terminal/run states, observer indicator, compact/too-small, reduced motion, monochrome/16/256/truecolor                                          | Keyboard-only, command palette, view keys, modal focus trap, resize, mouse where supported                               | Resolved by T-14/T-33: legacy rrepl tool/entry removed with typed tool.removed; terminal switcher and replay keybindings documented in docs/tui.md                  |
| GUI          | Terminal-first sidebar/workspace navigation, terminal tabs/panes/status/unread, transcript, semantic cells, inspector, replay/journal browser, settings/theme, permission/error/offline/reconnect states, help                           | same states, observer read-only, DPI/window sizes, reduced motion                                                                                     | Keyboard focus traversal, shortcuts, pointer/touch; kittest labels                                                       | Resolved by T-14/T-34: terminal-first GUI hides legacy cells; screenshot matrix archived in T-34/T-36                                                               |

Inventory commands:

- Web: node replen-daemon/tests/web/run.mjs (owner, observer, mobile,
  replay/journal, offline, theme, semantic cells).
- TUI: bash replen-tui/tests/tui/run.sh, tests/tui/mcp.sh,
  node replen-tui/tests/tui/autostart.mjs.
- GUI: bash replen-gui/tests/gui/run.sh (Xvfb/xdotool/ImageMagick) and
  kittest/unit tests via cargo.

## Information architecture and navigation

1. Sessions are the left navigation; the active chat opens with idle main
   terminal selected.
2. Within a chat, terminal tabs/panes are first-class: id, purpose, kind,
   status, unread count and observer/read-only badge. Creating a terminal
   appends it; retiring removes it from live panes and leaves a tombstone
   transcript reference.
3. Transcript is continuous per terminal with explicit run boundaries and
   semantic cells: diff (added/removed lines), table, markdown, error/exception,
   output and terminal state events.
4. Replay/journal browser shows recorded actions with generation components,
   exact review replay, fork replay and live re-execution divergences; a
   missing/changed generation is visible and never promised as bit-exact.
5. Observer/share view is a distinct read-only projection: no run, interrupt,
   terminate, input, create, update, fork or mutation controls; attempted
   mutations return typed terminal.read_only/permission.denied.
6. Command palette, search and modal focus follow one focus order; help lists
   every shortcut and keybinding.

## Layout, breakpoints and window sizes

| Surface     | Sizes                                        | Behavior                                                                           |
| ----------- | -------------------------------------------- | ---------------------------------------------------------------------------------- |
| Web desktop | >= 1280px                                    | sidebar 248px, transcript flexible, inspector 352px when open                      |
| Web tablet  | 768-1279px                                   | sidebar collapsible; inspector overlay; terminal tabs wrap                         |
| Web mobile  | <= 767px (tested 390px)                      | single column, bottom sheet navigation, 44px touch targets, no horizontal overflow |
| TUI large   | 120x36                                       | sidebar + main + optional inspector; full header/footer hints                      |
| TUI medium  | 80x24                                        | sidebar collapses; terminal switcher stays reachable                               |
| TUI compact | <= 60x18                                     | readable fallback notice; no panic/clipping regression                             |
| GUI         | 1280x800, 1024x700, 800x600, DPI 1.0/1.5/2.0 | sidebar collapses, critical controls stay visible, labels accessible               |

## Token, typography, focus and motion contract

Semantic roles (single source: replen-ui ThemeCatalog; Web adapter mirrors
them as CSS custom properties):

- background/surface/surface-raised, text/muted/faint, accent, success,
  warning, danger, border, diff-add/diff-remove, selection, focus, link.
- Ayu Dark is the default; Ayu Light, Ayumi and the existing catalog remain
  selectable. Status roles: running=accent, ok=success, warning=warning,
  error/denied=danger, unread=accent, observer=focus/muted.
- Typography: sans for chrome, mono for terminals/code with tabular numerics;
  line height >= 1.4 for prose, 1.2 for code.
- Spacing: 4px base scale; radius 10px web/desktop, 0-2px TUI/GUI chrome;
  elevation only for overlays.
- Focus: visible 2px focus ring using focus role on every interactive element;
  focus order follows reading order; modals trap focus and restore it.
- Motion: 120-200ms ease-out for state transitions; streaming updates do not
  animate layout; prefers-reduced-motion/reduced-motion disables animation.
- Contrast: body text >= 4.5:1, large text >= 3:1, focus/control boundary >=
  3:1; existing replen-ui validate_contrast thresholds are the minimum.
- Touch targets: >= 44x44 CSS px on mobile; keyboard targets >= 24x24.

## Accessibility acceptance criteria

- Every control has an accessible name/role/state (ARIA in Web/GUI, labels and
  textual indicators in TUI); live regions announce run completion,
  notification and permission changes.
- Keyboard-only paths cover navigation, terminal switching, palette, replay
  browser, theme switch, help and modal dismissal; no focus traps outside
  modals.
- Color is never the only status signal (text/icon/badge also present).
- Reduced-motion and monochrome/ANSI16 profiles remain usable.
- No horizontal overflow at 390px/768px/1280px Web breakpoints; no clipped
  critical control at tested TUI/GUI sizes.
- Secret redaction, ANSI/HTML/link sanitization and bounded output apply to
  every rendered surface and snapshot.

## Error, permission, observer and redaction presentation

Errors are typed and actionable (code + message + hint). Permission denials
name action and resource; observer controls are absent rather than disabled
where possible, and server refusal is the boundary. Offline/reconnect shows a
banner and rebuilds from snapshot + delta cursor without duplicating events.
Secrets and token-shaped values render as [REDACTED]; rendered UI events never
enter model context.

## Compatibility plan

- PP-11 region IDs/plugin documents: preserve protected regions and fixture
  compatibility in replen-ui document.rs; plugin document overrides remain
  validated and fail closed; region ids stay stable across Web/TUI/GUI.
- SW-04 parity tests: keep existing Web/TUI/GUI parity and golden tests green;
  update snapshots only for intentional terminal-first layout changes.
- QA-03 performance budgets: large-output rendering bounded/virtualized; terminal
  transcript/replay-journal bounds, 5k-event render, 10k-event reconnect and
  scale/soak budgets are recorded in docs/performance.md and enforced by T-35
  tests.

## Non-goals

- New protocol methods beyond T-35; second theme system; public publication or
  production deployment; bit-exact live re-execution claims; editing plugin
  document authority regions.

## T-31..T-37 acceptance mapping

| Item | Contract requirement                                                                 | Verification command / artifact                                                                    |
| ---- | ------------------------------------------------------------------------------------ | -------------------------------------------------------------------------------------------------- |
| T-31 | shared tokens/theme roles/primitives, parity, contrast/focus/motion, PP-11 overrides | cargo tests in replen-ui + replen-ui-web token parity; Web CSS/token checks; logs in evidence T-31 |
| T-32 | Web terminal-first workspace, observer/replay, a11y/mobile, virtualization           | node tests/web/run.mjs + screenshots; evidence T-32                                                |
| T-33 | TUI terminal panes, observer, replay, resize/themes, golden frames                   | tests/tui/run.sh, mcp.sh, autostart.mjs; evidence T-33                                             |
| T-34 | GUI terminal-first nav, observer/replay, kittest/Xvfb screenshots                    | cargo test replen-gui + tests/gui/run.sh; evidence T-34                                            |
| T-35 | UI protocol/state, multi-client parity, sanitization, performance budgets            | cargo tests + Playwright/TUI/GUI protocol tests; performance logs; evidence T-35                   |
| T-36 | cross-surface accessibility/visual/E2E acceptance, mutation proof                    | Web Playwright + TUI golden + GUI kittest/Xvfb consolidated; evidence T-36                         |
| T-37 | docs, screenshots/demo fixture, migration notes                                      | docs link/format checks + smoke commands; evidence T-37                                            |

## Baseline artifacts (T-30 E-30.2)

Tracked baseline artifacts at umbrella dd3390f:

- Web: replen-daemon/tests/web/artifacts/desktop-showcase.png,
  desktop-folio.png, mobile-390.png, mobile-390-menu.png,
  mobile-390-inspector.png, phone-390.png, terminal-owner.png,
  terminal-observer.png, ui-document.png, ui-document-override.png,
  offline-banner.png, error-retry.png, rewind-dialog.png,
  notifications-settings.png, graph-inspector.png, background-panel.png,
  queue-paused.png, operator-question.png, presence-two-clients.png,
  daemon-parity.png, daemon-showcase.png, showcase-after-share.png.
- TUI: replen-tui/tests/tui/artifacts/tui-showcase-80x24.txt,
  tui-showcase-120x36.txt, tui-interaction-showcase.txt, tui-style-folio.txt,
  tui-too-small.txt, tui-color-_.ansi, and artifacts/mcp/_.png/.svg/.ansi/.txt
  (theme, palette, permission, transcript, reduced-motion, plugin styles).
- GUI: replen-gui/tests/gui/artifacts/gui-showcase.png, gui-palette.png,
  gui-palette-closed.png, gui-sidebar-closed.png, gui-help.png.

Baseline inventory command output is archived at
/tmp/opencode/evidence/T-30/baseline-inventory.txt.

## Skill activation log (T-30 E-30.3)

Harness skills used for this contract: frontend-design,
designing-frontend-interfaces, frontend-design-skills, design-taste-frontend,
impeccable, tui-design, opentui, replen-ui-design,
building-accessible-interfaces, technical-writing, ui-ux-pro-max.

External candidate skills (anthropics frontend-design, ibelick improve-ui /
fixing-accessibility / fixing-motion-performance / create-design-md, optional
TypeUI and opentui-skill) are not vendored in this pre-production checkout and
network skill installation is not performed; skipped with recorded reason
instead of silently dropping. Equivalent local harness skills above cover the
assigned scope and revisions are pinned by the harness skill directory.

## Reviewed checklist

- [x] Surface/state inventory complete for Web/TUI/GUI.
- [x] Terminal-first IA, multi-terminal, replay/journal and observer flows.
- [x] Token, breakpoint, accessibility, motion and redaction tables.
- [x] PP-11/SW-04/QA-03 compatibility and non-goals.
- [x] Baseline artifact paths and revision recorded.
- [x] Skill activation/skips recorded; T-31..T-37 acceptance mapping linked.
