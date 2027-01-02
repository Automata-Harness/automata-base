# Restructure application verification report (V3)

Date: 2027-01-02
Environment: installed source prefix /tmp/opencode/replen-prefix-v1, isolated
workspace/state under /tmp/opencode/v3-smoke, TZ=UTC, LC_ALL=C.UTF-8, no network.

## Scenarios

Command log: /tmp/opencode/v3-smoke.log (EXIT=0)

- CLI --version: exit 0 output replen 0.1.0; --help exit 0.
- TUI --once --width 80 --height 24 --color auto-started daemon: exit 0, 24
  lines / 1599 bytes, daemon pid cleaned afterwards. Raw frame saved at
  /tmp/opencode/v3-tui-once.txt; ASCII-escaped artifact at
  verification/v3-tui-once.txt (non-ASCII glyphs written as \uXXXX escapes).
- TUI MCP open/screen on showcase fixture at 80x24: open/screen ok, 24 lines.
  Raw screen at /tmp/opencode/v3-tui-mcp-screen.txt; ASCII-escaped artifact at
  verification/v3-tui-mcp-screen.txt.
- replend serve on a Unix socket with --headless: handshake returned welcome
  protocol 1.1, server name replend version 0.1.0, features event.cursor,
  event.filter, session.multiplex.
- replen-web standalone: /api/health 200 with daemon/actions metadata; / index
  200 (604 bytes, references boot.js); /boot.js 195 bytes, /app.js 31344 bytes,
  /app_bg.wasm 1601224 bytes.
- replen plugins validate --root workspace: exit 0 with ok=3 bundled plugins.
- replen-gui --help: exit 0. Headless GUI with a live web backend and no
  DISPLAY/WAYLAND_DISPLAY exits 1 with winit EventLoopError naming missing
  WAYLAND_DISPLAY/WAYLAND_SOCKET/DISPLAY; recorded as environment limitation
  (no virtual display tool available; --no-start without daemon also refused
  with exit 1). Log /tmp/opencode/v3-gui-headless.log.

## Evidence

- /tmp/opencode/v3-smoke.log
- verification/v3-tui-once.txt (if ASCII)
- verification/v3-tui-mcp-screen.txt (if ASCII)
