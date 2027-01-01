# UI rework accessibility and usability review (T-36)

Status: reviewed. Date: 2026-12-25. Reviewer: opencode. Scope: Web, TUI and
GUI terminal-first rework on final UI revision (UI source base 42f169e,
daemon 75d419f, tui 90af6da, gui bfbee32; final pins base 464f02d,
daemon 3df6cc9, tui 6307a18, gui 1467f3d). Raw logs and artifacts:
`/tmp/opencode/evidence/T-36/`.

## Checklist and disposition

| Area                   | Check                                                                                                                                                              | Evidence                                                                                                           | Disposition |
| ---------------------- | ------------------------------------------------------------------------------------------------------------------------------------------------------------------ | ------------------------------------------------------------------------------------------------------------------ | ----------- |
| Keyboard-only paths    | Web Tab/Shift+Tab focus order, palette/dialog/focus-visible; TUI view keys/Alt-2/terminal selection/fork modal/help; GUI kittest keyboard overlays/focus traversal | Web Playwright test 35/46; TUI state tests + MCP terminal 3 scenarios; GUI accessibility + terminal_rework kittest | pass        |
| Labels and semantics   | Web ARIA roles/labels/duplicate-id audit; TUI textual state/observer/switcher labels; GUI AccessKit labels                                                         | Web test 35/43/45; TUI terminal_view/golden; GUI accessibility/ui_document_adapter/terminal_rework                 | pass        |
| Contrast               | Web token contrast >=4.5 on desktop/mobile; TUI shared semantic theme roles/goldens; GUI theme catalog and observer/reduced-motion rendering                       | Web test 35; TUI tokens/golden; GUI tokens/terminal_rework                                                         | pass        |
| Reduced motion         | Web prefers-reduced-motion CSS + steady live region; TUI REPLEN_REDUCED_MOTION steady caret; GUI Reduce motion checkbox/env animation_time=0                       | Web test 35; TUI mcp reduced-motion check; GUI terminal_rework                                                     | pass        |
| Touch targets          | Web controls and terminal tabs >=44px on coarse/mobile; observer controls absent                                                                                   | Web test 36/45                                                                                                     | pass        |
| Responsive/DPI         | Web 390px mobile/tablet/desktop no overflow; TUI 120x48/80x24/60x16 and 40x10 too-small floor; GUI 1280x800/1024x700/800x600 and DPI 1.5                           | Web test 9/36; TUI resize tests + MCP screenshots; GUI Xvfb 11 screenshots                                         | pass        |
| Theme catalog          | Web 21-theme CSS/token parity; TUI 14 bundled skins/goldens; GUI theme cycle                                                                                       | Web token parity unit; TUI tokens/golden; GUI terminal_rework/Xvfb matrix                                          | pass        |
| Observer behavior      | Web/TUI/GUI owner/observer parity, read-only badge, no mutation controls, server refusal after reload                                                              | Web test 43/44/45; TUI observer state/golden/MCP; GUI terminal_rework + Xvfb observer                              | pass        |
| Sanitization/redaction | ANSI/HTML/link/image stripping and bounds; secret/token redaction; no legacy REPL remnants                                                                         | protocol/ui-web/ui tests + Playwright 43; mutation proofs mutation matrix                                          | pass        |
| Reconnect/multi-client | Snapshot+delta rebuild, offline banner/cached state/retry, presence, duplicate action idempotency, read-only share/observer reload                                 | Web tests 34/37/38/39/45; daemon Playwright 8 tests; protocol parity tests                                         | pass        |
| Legacy removal         | Active rrepl returns typed tool.removed; old saved sessions project to terminal transcript; legacy cells hidden when terminals exist                               | T-14 evidence; TUI terminal_view test; Web Playwright test 43; mutation proof legacy-cell                          | pass        |

## Mutation proof (E-36.3)

Four critical guards were disabled one at a time, targeted tests exited 101
(failure), and restored trees exited 0:

- observer guard (`observer_active` -> false): `terminal_view_renders_states_semantics_observer_and_unknown_fallback` failed.
- accessibility label (`terminal_tab_html` aria-label -> constant): `terminal_tabs_replay_journal_observer_and_bounds` failed.
- markdown/ANSI sanitizer (`sanitize_markdown` skips ANSI strip): `terminal_sanitizers_strip_ansi_html_links_images_and_cap_size` failed.
- legacy-cell removal (TUI `cell` filter disabled when terminals exist): `terminal_view` suite failed.

Matrix and logs: `/tmp/opencode/evidence/T-36/mutations/matrix.txt` and
`*.log`.

## Known limitations for T-37 / owner review

- CI accessibility is automated (roles/labels/focus-order/contrast math/
  reduced-motion/DOM semantics) and not a manual screen-reader session on real
  AT hardware; T-37 should list this as an owner-run manual check.
- GUI Xvfb screenshots are presence/layout/frame-change evidence, not
  pixel-diff snapshots (font/renderer variance across hosts); kittest/golden
  suites carry deterministic semantics and TUI/Web have deterministic golden
  frames/snapshots.
- TUI floor below 40x10 intentionally shows `terminal too small`; 60x16 and
  80x24 are the supported compact sizes.
- Web forced-colors/high-contrast OS mode and browser zoom beyond the tested
  390/768/1280 CSS widths are documented as owner-run manual checks.
- No open P0 UI blocker identified; all four mutation guards are enforced by
  tests. Offline Playwright test in T-35 required rebuilding stale generated
  static wasm assets; T-36 final run rebuilt with scripts/build-web.sh and
  passed 46/46 with no unexplained reruns.
