# Client surfaces: TUI, Web, GUI and desktop packaging

Replen ships three daily-driver surfaces over the same snapshot/action
contract: the terminal client (`replen-tui`), the Rust/WASM web client
(`replen-ui-web` served by `replen-web`) and the native egui desktop client
(`replen-gui`). This page is the parity matrix, the explicit surface
differences, the accessibility and responsive contract, offline recovery, i18n
readiness and desktop packaging proof.

## Parity matrix

Legend: `yes` is implemented and covered by surface tests or browser/E2E
tests; `different` is implemented with a documented surface-specific form;
`deferred` names the one deliberately TUI-only debug surface.

| Capability                                                                      | TUI             | Web                    | GUI                                          | Evidence / notes                                                                                                                                                                                     |
| ------------------------------------------------------------------------------- | --------------- | ---------------------- | -------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Session create, select, rename, delete, close/reopen tab                        | yes             | yes                    | yes                                          | Web sidebar rename/delete dialogs + tab close; GUI sidebar rename/delete controls; backend actions shared                                                                                            |
| Queue follow-ups while streaming or paused, edit, cancel, clear, take, resume   | yes             | yes                    | yes                                          | Web queue strip and composer queue label; GUI Queue panel; scenario and daemon E2E                                                                                                                   |
| Harness pause/resume boundary                                                   | yes             | yes                    | yes                                          | `harness_pause` / `harness_resume` topbar controls                                                                                                                                                   |
| Conversation rewind, undo, fork at safe boundary, optional workspace restore    | yes             | yes                    | yes                                          | Confirmation calls `rewind_revision` then `rewind` / `rewind_fork` / `rewind_undo`; Web Playwright and daemon E2E; GUI kittest                                                                       |
| Durable session goal set, budgets, pause/resume, complete with evidence, clear  | yes             | yes                    | yes                                          | Shared `goal_action`; Web inspector Goal tab + `/goal` slash; GUI Goal tab + `/goal` composer                                                                                                        |
| Attachments upload, list, preview, remove mention, size cap                     | yes             | yes                    | yes                                          | Web file input with base64 upload + bounded preview; GUI path attach + preview; daemon store actions                                                                                                 |
| Permissions and operator questions                                              | yes             | yes                    | yes                                          | Host controls shared; Web/daemon E2E approves/denies and answers options                                                                                                                             |
| Plugins, plugin commands, custom panes, palette                                 | yes             | yes                    | yes                                          | Web sandboxed HTML pane; GUI canvas/scene + explicit fallback; palette/keybinding commands                                                                                                           |
| Command palette and help overlays                                               | yes             | yes                    | yes                                          | Web Ctrl+K / F1 / Escape; GUI palette and help windows; kittest keyboard traversal                                                                                                                   |
| Transcript search / filter                                                      | yes             | yes                    | yes                                          | Web Ctrl+F bar with next/previous and match count; GUI filter bar + Ctrl+F focus; TUI Ctrl+F                                                                                                         |
| Inspector: Context, REPL, Run, Goal, Graph, Plugins, Automations, Notifications | yes (TUI views) | yes                    | yes                                          | Web 11 inspector tabs; GUI tabs plus Instructions, Symbols and Subagents in Context; notification controls enable/test/quiet                                                                         |
| Instructions, Symbols, Subagents inspection                                     | yes             | yes                    | yes                                          | Web dedicated tabs; GUI Context sections; snapshots carry fields                                                                                                                                     |
| Workspace graph facts and filtering                                             | yes             | yes                    | yes                                          | Web Graph panel with filter/counts; GUI Graph panel; daemon stores `display` `graph_view` facts                                                                                                      |
| Automations management                                                          | yes             | yes                    | yes                                          | Shared durable automation actions                                                                                                                                                                    |
| Error recovery: retry failed action, dismiss banner, reconnect after offline    | yes             | yes                    | yes                                          | Web caches snapshot offline, shows reconnect banner/retry; GUI Retry/Reconnect controls                                                                                                              |
| Terminal-first workspace, multi-terminal tabs/switcher/status/unread/REPL-Tools | yes             | yes                    | yes                                          | TUI TERMINALS switcher + Alt-2 pane with per-terminal REPL-Tools; Web terminal-tabs and terminal-tools list; GUI terminal tab selectable panes and REPL-Tools lines; TUI MCP, Playwright and kittest |
| Continuous terminal transcript, semantic diff/table/markdown and bounded output | yes             | yes                    | yes                                          | Run boundaries, sanitized semantic cells, 512-event transcript bound and replay journal bound across surfaces; tests in TUI/Web/GUI suites                                                           |
| Replay/journal browser with generations, review, fork and divergence note       | yes             | yes                    | yes                                          | Recorded replay exact; fork branches session (owner only); live re-execution can diverge on changed generation components                                                                            |
| Read-only observer mode without mutation controls                               | yes             | yes                    | yes                                          | TUI OBSERVER banner + no composer regions; Web observer DOM and 403 refusal; GUI observer view hides Send/New session/Rewind/Fork and shows Reconnect only                                           |
| Theme catalog and reduced-motion controls                                       | yes             | yes                    | yes                                          | Shared replen-ui theme catalog; Web prefers-reduced-motion; TUI REPLEN_REDUCED_MOTION; GUI Theme cycle + Reduce motion checkbox/env                                                                  |
| Debug raw full snapshot JSON view                                               | yes             | deferred               | deferred                                     | TUI-only developer diagnostic; the full snapshot is still available from `GET /api/state` and never hidden silently (inspector shows named errors/fallbacks)                                         |
| Terminal mouse/OSC/clipboard rhythm                                             | yes             | different              | different                                    | Browser/GUI use native selection, clipboard and windowing; no terminal emulation is claimed                                                                                                          |
| Custom plugin HTML pane                                                         | different       | yes (sandboxed iframe) | deferred (canvas/scene; HTML fallback shown) | Web renders plugin HTML in a scriptless `sandbox` CSP iframe; GUI shows the declared fallback text explicitly, never hides it                                                                        |

No P0 flow from the TUI is missing on Web or GUI. The deferred rows are the
TUI-only Debug raw JSON view, terminal-specific presentation, and plugin HTML
in the native GUI where the documented fallback text is rendered instead of
silently dropping the pane.

## Web responsive and accessible contract

- Landmarks: `banner`, `main`, `complementary` inspector/sidebar,
  `navigation` session list, `tablist`/`tab` for shared UI document and
  inspector sections, `dialog`/`alertdialog` with `aria-modal`, `alert`
  for errors/connection loss and `status` for notices/match counts.
- Keyboard: `Ctrl+K` palette, `Ctrl+F` search, `F1`/`?` help,
  `Enter`/arrow navigation in palette and search, `Escape` closes the top
  overlay (preview, attachments, rewind, rename, delete, palette, help,
  artifact, search, then panels). `Enter` sends in the composer and
  `Shift+Enter` inserts a newline. Every button has an accessible name;
  focus-visible outlines use the theme focus token.
- Focus and announcements: dialog inputs receive focus on open, active session
  has `aria-current="page"`, transcript announces streaming via
  `aria-busy`, and permission/question controls stay host-rendered outside
  plugin documents.
- Contrast and themes: bundled themes keep body/muted text at WCAG AA 4.5:1
  on their bg/surface tokens; the Playwright audit computes contrast from
  computed styles for visible key selectors. `prefers-contrast: more`
  strengthens muted/border tokens and focus width.
- Reduced motion: `prefers-reduced-motion: reduce` collapses animation and
  transition durations, iteration counts and smooth scrolling; status text
  remains meaningful without motion.
- Mobile: below 1220px the inspector becomes a drawer, below 1000px the
  sidebar becomes a drawer with backdrop and `Escape`; at 390px there is no
  horizontal page overflow, and coarse-pointer/mobile widths enforce 44px
  minimum touch targets for buttons, inputs and selects. Desktop, tablet and
  phone widths are covered by the Playwright matrix with screenshots.
- i18n readiness: the document carries `lang` (overridable with
  `window.__replenLocale` during tests/embedding). Labels rendered through the
  catalog helper can be overridden with `window.__replenI18n` keys
  (`commands`, `send`, `queue`, `search`, `attach`, `pause`, `resume`,
  `reconnect`, dialog titles) without recompiling; the Playwright suite
  asserts the override and locale attribute. Template literals and pluralized
  labels stay simple for future message catalogs.

## Offline and reconnect behavior

The web client keeps the last accepted snapshot visible while offline instead
of blanking the transcript. Browser `offline` and EventSource error paths set
the connection indicator to Offline and show an alert banner with a Reconnect
button; `online` and `open` events reconcile via `GET /api/state`. Failed
actions keep the draft and expose Retry for the exact action, while final
backend refusals render a dismissible error banner. Snapshots are ordered by
epoch/revision so duplicate or stale SSE frames and action responses cannot
regress or detach the rendered DOM. The GUI polls state, preserves the last
snapshot on error, keeps the failed action for Retry, and offers Reconnect.

## Remote access, presence and read-only shares

The desktop is local-first: the daemon listens on a mode-0600 loopback Unix
socket checked against the effective UID. Remote access defaults to an SSH
tunnel to that socket (`ssh -N -L ...`) and only opts into a TLS listener with
`replen remote configure`, bearer tokens and optional one-time pairing codes.
Reconnecting clients resume from their last event cursor through `subscribe.from`
and catch up exactly once; the Web client reconciles with `GET /api/state` after
offline recovery and never regresses a newer epoch/revision.

The Web sidebar footer shows the number of connected clients, and the snapshot
`presence` object lists client ids, surfaces and connection times. Duplicate
mutating HTTP requests carrying the same `action_id` replay one cached response
or fail with a typed conflict instead of applying twice. The share flow
(`share_create`, `share_list`, `share_revoke`) produces an expiring GET-only
view at `/share/<token>`: secrets are redacted by default, pending permissions
appear without approval or execution controls, and revoked or expired links
return 410. Share views and refusals are recorded in the workspace share audit
log without the token. Session handoff across machines uses
`replen session export|import|inspect` redacted archives with checksum,
optional signature and optional passphrase encryption; see
[install.md](install.md) and [security.md](security.md).

## Subagents and workflows

The TUI Subagents tab (`Alt-6`), Web inspector Subagents panel and GUI
Subagents section consume the shared `subagents` snapshot rows. Runtime
delegation rows include role, narrowed permissions, status, tokens, redacted
finding/summary and expandable trace events; the Web and GUI panels show the
live trace and recent workflow run/artifact status. Child runs use synthetic
session references and never appear as or reorder parent session tabs. See
[delegation.md](delegation.md).

## Background work

The Web inspector includes a Background tab showing persisted worker limits,
task rows with status/reason/worktree, Start demo task/Refresh controls,
Pause/Resume/Cancel/Fork/Cleanup buttons and an inline diff review panel for
untracked and tracked changes. The same state and controls are available through
`replen bg ...`; snapshots carry `background` for other clients. See
[background.md](background.md) for limits, isolation and recovery rules.

## Notifications and attention controls

Notification routing is opt-in and shared by every surface through the
workspace snapshot/action contract and `replen notify` CLI. The Web and GUI
inspector Notifications tabs show enabled state, channel/rule counts, recent
delivery audit and controls to enable/disable, send a test notification and
clear quiet hours; the TUI palette exposes the same enable/disable, test and
clear-quiet actions. Deep links (`/?session=<id>`) select the referenced
session on load. See [notifications.md](notifications.md) for schema examples,
channel formats and security notes.

## Desktop packaging

The GUI is a native eframe/egui binary with AccessKit accessibility and no
webview, no embedded browser engine, no remote JavaScript and no background
auto-update daemon. That removes the webview threat surface entirely; updates
are explicit through the signed release pipeline described in
[install.md](install.md) and [../packaging/README.md](../packaging/README.md).

The release pipeline (PF-02) builds `replen-gui` in every target archive
and packages the same binary into the optional Linux `.deb`. The signed
release directory carries deterministic tarballs, CycloneDX SBOM, in-toto SLSA
provenance, `release.json`, `SHA256SUMS` and detached Ed25519
`SHA256SUMS.sig`. Verify and install with the owner-pinned public key:

```sh
python3 packaging/verify_release.py --release-dir dist \
  --public-key /secure/replen-release-pub.pem --require-target linux-x86_64
./packaging/install-release.sh --release-dir dist \
  --public-key /secure/replen-release-pub.pem --prefix /tmp/replen-prefix
```

The packaged GUI smoke launches `<prefix>/bin/replen-gui` against a local
`replen-web` loopback backend under Xvfb, connects to the real daemon
socket, renders the snapshot and responds to keyboard overlays:

```sh
REPLEN_TARGET_DIR=components/gui/target bash components/gui/tests/gui/run.sh
```

Local dry-run release evidence uses `--dry-run --ephemeral-key`; publishing
to a public registry or mirror remains owner-gated and disabled in
pre-production. macOS and Windows native artifacts are produced by the same
matrix workflow on their native runners (workflow disabled in pre-production,
so only Linux local smoke is claimed as executed).

## Terminal-first workflow and shortcuts

Web, TUI and GUI open on the active session's terminal workspace. The terminal
switcher lists every terminal with state, purpose, unread count and read-only
projection; selecting a terminal shows its continuous transcript with subtle run
boundaries and semantic diff/table/markdown cells attached to the run that
emitted them. Large transcripts are bounded (512 terminal events, 64 replay-journal
runs and 64 detail events per expanded run) with explicit omission markers.

- **Web:** terminal tabs are anchors with accessible labels; replay journal
  Review expands bounded sanitized events and Fork from here opens the rewind/fork
  confirmation for runs with cell boundaries; the live region announces session,
  streaming and unread changes. Shortcuts: Ctrl+K palette, Ctrl+F search, F1/? help,
  Escape closes the top overlay; terminal controls remain keyboard reachable.
- **TUI:** Alt-2 opens Terminals/Repl; Up/Down or [ / ] selects a terminal
  (`terminal N/M`), f opens the fork modal, o/r/t retain fixture-only cell
  metadata handling for archived snapshots, PageUp/PageDown scrolls, F1 help.
- **GUI:** terminal tabs and per-terminal panes, Review/Hide review journal
  toggle, Fork from here owner confirmation, Theme cycle, Reduce motion checkbox
  (and REPLEN_REDUCED_MOTION=1). Observer mode hides mutation controls and
  offers only Reconnect/read-only views.

Observer views are read-only by construction: Web/GUI/TUI omit input, run,
interrupt, terminate and fork controls, show a read-only badge/banner, and the
server refuses direct mutations with `terminal.read_only` even after reload.
Reconnect rebuilds the identical transcript from snapshot plus deltas without
duplicating or losing events; the daemon projection marks every observer event
and terminal read-only.

See [ui-demo.md](ui-demo.md) for reproducible demo commands, screenshots and
the demo transcript; [ui-accessibility-review.md](ui-accessibility-review.md)
records the accessibility/usability checklist, mutation proof and known
limitations; [ui-rework.md](ui-rework.md) and [ui-regions.md](ui-regions.md) hold
the design/token/region contracts.

## Migration from REPL cells and rrepl

Active `rrepl` and `tools.*` agent surfaces are removed. An old invocation
returns a typed `tool.removed` error naming `replen.<module>.<tool>`,
`replen.terminal.*` or `terminal_run` as the replacement; it never silently
falls back or executes code. Saved sessions with cell blocks are projected by the
daemon terminal projection into terminal transcripts; Web/TUI/GUI skip legacy cell
cards whenever terminals are present, and archived fixtures without projection are
read-only metadata only. Use `terminal_create`/`replen.terminal.create`,
`terminal_run`/`replen.terminal.run`, replay Review for exact recorded output,
Fork from here/new terminal for branching, and semantic cells for diff/table/markdown
display. See [repl-terminals.md](repl-terminals.md) and
/tmp/opencode/evidence/T-14/ for the removal/allowlist evidence.

## Proof and commands

- Web scenario matrix (desktop/mobile, keyboard-only, reconnect, a11y audit,
  contrast, reduced motion, every capability screenshot):
  ```sh
  cd components/daemon/tests/web && npm ci && node run.mjs
  ```
- Web daemon-backed E2E (prompt/kernel/rerun/permission/goal/attachments/
  rename/queue/rewind/replay):
  ```sh
  cd components/daemon/tests/web && node daemon.mjs
  ```
- GUI egui/kittest accessibility + ui-document + terminal rework suites:
  `cd components/gui && cargo test --locked -p replen-gui`
- GUI real-binary screenshot matrix (terminal owner, 1024x700, 800x600,
  Ayu Light theme, observer + reduced motion, DPI 1.5) is captured by
  components/gui/tests/gui/run.sh into components/gui/tests/gui/artifacts/
  (gui-terminal-owner.png, gui-1024x700.png, gui-800x600.png,
  gui-theme-ayu-light.png, gui-observer-reduced-motion.png, gui-dpi-1.5.png).
- GUI objective regression details for this task live under
  `/tmp/opencode/evidence/SW-04/` during production-readiness work.
- TUI golden/state and headless MCP terminal suite:
  `cd components/tui && cargo test --locked -p replen-tui --test golden --test terminal_view --test tokens --test ui_document && python3 tests/tui/mcp_terminal.py`
