# Terminal-first UI demo and screenshots

This page is the reproducible demo fixture and visual index for the T-30..T-37
terminal-first rework across Web, TUI and GUI. All images are captured from the
final acceptance run (see `/tmp/opencode/evidence/T-36/` for raw logs and the
full artifact index).

## Reproduce locally

The demo uses the deterministic terminal scenarios already carried by the
daemon/Web fixture (`terminal` for multiple terminals, semantic cells, replay
journal and observer; `terminal_observer` for TUI observer read-only):

```sh
# from the umbrella repository root
cargo build --locked -p replen-web --manifest-path components/daemon/Cargo.toml
REPO=$(pwd)
mkdir -p /tmp/opencode/replen-ui-demo
(cd /tmp/opencode/replen-ui-demo && "$REPO/components/daemon/target/debug/replen-web" --port 8787 --step-ms 150)
curl -s -X POST -H 'Content-Type: application/json' -H 'X-Replen-UI: 1' \
  -d '{"type":"reset","scenario":"terminal"}' http://127.0.0.1:8787/api/action
# Open http://127.0.0.1:8787/ (owner) and /?observer=1 (read-only observer)

# Automated Web/TUI/GUI acceptance captures
(cd components/daemon && bash scripts/build-web.sh && node tests/web/run.mjs)
python3 components/tui/tests/tui/mcp_terminal.py
REPLEN_WEB="$PWD/components/daemon/target/debug/replen-web" \
  bash components/gui/tests/gui/run.sh
```

The Web fixture scenario contains `main` (idle, semantic diff/table/markdown
cells plus unknown-event fallback), `worker` (running), `build` (program
terminal exited) and `retired` (terminated), with replay/journal generations
and an observer view that receives live output without mutation controls.

## Demo transcript (terminal-first flow)

```text
Session: Terminal workspace (sess_terminal)
Terminals: main (idle, primary python) | worker (running, worker build)
           | build (exited, build program) | retired (terminated)
Owner view: composer + Run/Interrupt/Terminate controls; terminal tabs;
            replay journal Review + Fork from here; live announcer.
Observer view (/?observer=1): OBSERVER badge, read-only terminal rows,
            no input/run/interrupt/terminate/fork controls; actions return
            403 terminal.read_only after reload.
Replay journal: runs grouped by run_id with generation components; Review
            expands bounded sanitized events (64/run); divergence note
            states recorded replay is exact and live re-execution can diverge.
Reconnect: offline banner keeps cached transcript; reconnect rebuilds from
            snapshot + deltas without duplicate/lost events.
```

## Screenshot index

### Web

![Web owner terminal view](assets/ui-rework/web-terminal-owner.png)

_Owner terminal view: switcher, semantic cells, replay journal and owner controls._

![Web observer terminal view](assets/ui-rework/web-terminal-observer.png)

_Read-only observer view: badge and no mutation controls._

![Web replay journal browser](assets/ui-rework/web-terminal-replay-journal.png)

_Replay/journal browser with generation metadata and bounded event detail._

![Web mobile 390px layout](assets/ui-rework/web-mobile-390.png)

_Mobile 390px layout with 44px touch targets and no horizontal overflow._

### TUI

![TUI owner terminal view](assets/ui-rework/tui-terminal-owner.svg)

_Owner terminal view with TERMINALS switcher and replay/journal tab._

![TUI observer terminal view](assets/ui-rework/tui-terminal-observer.svg)

_Observer view with OBSERVER / READ-ONLY banner and fork disabled._

Additional deterministic golden frames:
`components/tui/crates/replen-tui/tests/golden/terminal-view-120x48.txt`
and theme/skin frames under `components/tui/crates/replen-tui/tests/golden/`.

### GUI

![GUI terminal owner](assets/ui-rework/gui-terminal-owner.png)

_GUI terminal-first workspace with tabs, switcher, replay browser and inspector._

![GUI observer reduced motion](assets/ui-rework/gui-observer-reduced-motion.png)

_GUI observer view with reduced motion and no mutation controls._

![GUI 1024x700 layout](assets/ui-rework/gui-1024x700.png)

_GUI compact 1024x700 layout; 800x600 and DPI 1.5 are captured by
tests/gui/run.sh and indexed in `/tmp/opencode/evidence/T-36/`._

![GUI Ayu Light theme](assets/ui-rework/gui-theme-ayu-light.png)

_GUI theme catalog switch (Ayu Light); theme cycle covers the bundled catalog._

## Related contracts

- Design/token contract: [ui-rework.md](ui-rework.md), [ui-regions.md](ui-regions.md).
- Accessibility review and known limitations: [ui-accessibility-review.md](ui-accessibility-review.md).
- Client parity/keyboard shortcuts: [clients.md](clients.md), [tui.md](tui.md).
- Terminal protocol and migration: [repl-terminals.md](repl-terminals.md).
