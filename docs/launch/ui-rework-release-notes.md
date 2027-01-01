# Terminal-first UI rework release notes (T-30..T-37)

Status: ready for owner review. Date: 2026-12-25. Final UI revision (source):
base 42f169e, daemon 75d419f, tui 90af6da, gui bfbee32. Final dependency pins:
base 464f02d (Python runtime descriptor generation fix), daemon 3df6cc9,
tui 6307a18, gui 1467f3d; UI source is unchanged by the final pin commit.

## What changed

- **Web/TUI/GUI terminal-first workspace:** one continuous transcript per
  terminal with switcher/status/purpose/unread/read-only badges, subtle run
  boundaries, semantic diff/table/markdown cells and bounded rendering.
- **Replay and journal browser:** Review expands bounded sanitized event detail
  with generation components/changed marker; owner Fork from here branches via
  the session fork confirmation; observer views offer Review only; the divergence
  note states recorded replay is exact and live re-execution can diverge.
- **Observer/read-only mode:** Web/GUI/TUI omit input/run/interrupt/terminate/fork
  controls, show a read-only badge/banner, and server actions return typed
  `terminal.read_only` refusals even after reload.
- **Themes, tokens, motion, accessibility:** shared `replen-ui` token/theme
  source, 21-theme CSS parity, TUI/GUI adapters, reduced-motion controls and
  keyboard/focus/ARIA/AccessKit coverage.
- **Legacy removal:** `rrepl`, legacy REPL cell cards and `tools.*` are removed
  with typed `tool.removed` errors; old saved sessions project to terminal
  transcripts; archived fixture snapshots render read-only metadata only.
- **Protocol/performance:** shared snapshot/delta/reconnect projection, insensitive
  sanitization/redaction, bounded 512-event transcript / 64-run replay journal /
  64-event replay detail, 10k-event reconnect budget and scale/soak gate.

## Documentation and artifacts

- Demo and screenshot index: [../ui-demo.md](../ui-demo.md)
- Accessibility/usability review: [../ui-accessibility-review.md](../ui-accessibility-review.md)
- Design/token/region contracts: [../ui-rework.md](../ui-rework.md),
  [../ui-regions.md](../ui-regions.md)
- Terminal protocol and migration: [../repl-terminals.md](../repl-terminals.md)
- Hot reload: [../hot-reload.md](../hot-reload.md)
- Findings register: [../findings-terminal-integration.md](../findings-terminal-integration.md)
- Screenshots: `docs/assets/ui-rework/` (Web owner/observer/replay/mobile,
  TUI owner/observer SVG+PNG, GUI owner/observer-reduced-motion/1024x700/Ayu Light).
- Full raw evidence index and logs: `/tmp/opencode/evidence/T-30/` through
  `T-37/` (including `T-36/visual-index.json` and `T-36/mutations/matrix.txt`).
- Release notes for owner review: this file.

## Migration notes

1. Replace `rrepl`/REPL cell flows with terminal tools: `terminal_create`,
   `terminal_run`, `terminal_read`, `terminal_wait`, `terminal_notify`,
   `terminal_status`, `terminal_list`, `terminal_interrupt`,
   `terminal_terminate`, `terminal_update` or the matching
   `replen.terminal.*` Python methods.
2. Replace `tools.<namespace>.<tool>` with `replen.<namespace>.<tool>`; old
   calls return typed `tool.removed` naming the replacement.
3. Replace rerun UI flows with a new `terminal_run` or replay Review/Fork;
   review never executes tools, and live re-execution reports divergence rather
   than claiming bit-exact heap replay.
4. Old saved sessions with cells project to terminal transcripts automatically;
   archived snapshots without projection are test/archive fixtures only.
5. Keep validations against current generations: hot reload stages/validates
   before atomic commit; permission tightening applies to the next call even
   inside an old run; replay reports missing/changed generations explicitly.

## Verification summary

- Web Playwright 46 passed + daemon-backed Playwright 8 passed (T-36).
- TUI golden/terminal_view/tokens/ui_document 20 passed; MCP terminal 3 passed;
  TUI MCP full interaction suite result recorded in T-36 evidence.
- GUI cargo test suite, clippy/fmt and Xvfb matrix 11 screenshots passed.
- Mutation proof: observer guard, accessibility label, sanitization and
  legacy-cell removal each failed targeted tests (exit 101), restored green.
- Docs checks: contract, docs links/examples, hot-reload doc checker, terminal
  prompt snapshot, generated references, site build/check and site smoke pass.
- QA-03 quick scale/soak gates passed; PP-11/SW-04 regression tests remain green.

## Owner review checklist

- [x] Docs updated and cross-linked (clients, tui, ui-regions, repl-terminals,
      hot-reload, architecture, permissions, security, extensions, demo, review).
- [x] Screenshots and demo transcript archived and referenced; no missing image
      links in docs site build/check.
- [x] Migration notes for REPL cells/rrepl/tools.\* recorded; stale-instruction
      search archived under `/tmp/opencode/evidence/T-37/stale-search.txt`.
- [x] Internal accessibility/usability review, mutation proof and known
      limitations recorded in `docs/ui-accessibility-review.md`.
- [ ] Owner-run manual check (if required): real screen-reader pass, OS forced
      colors/high-contrast, and native hardware DPI/screenshot review. Not a T-36
      automated-gate failure; recorded as a documented manual limitation.
