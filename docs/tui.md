# TUI, headless MCP, styles, views and plugin controls

## Launch

`automata-tui` discovers the published machine daemon or starts `automatad serve`
detached and connects to its embedded web surface. That daemon hosts every
workspace it is asked to open: each workspace keeps its own config, plugins,
event log at `<workspace>/.automata/sessions`, sessions and private socket.
The TUI focuses one workspace at a time; GUI and the daemon-hosted web UI see
the sessions of every registered workspace. Several TUI processes may attach
to the same daemon. A stale socket left by a killed daemon is probed with a
connect and replaced before binding, while a live socket is never unlinked.

Switch the focused workspace at any time with `:cd <path>` or the palette's
`Switch workspace (cd)…` item; switching loads that workspace's session list.
Each TUI remembers its selected session per workspace in the gitignored
`<workspace>/.automata/state/tui-sessions.json`, keyed by `--instance NAME`,
`AUTOMATA_TUI_INSTANCE`, the terminal TTY, or the terminal-multiplexer pane.
Optional overrides remain
`--backend`, `--workspace`, `--port`, `--state-dir`, `--instance`, `--no-start`,
`--keymap`, `--style`, `--style-file`, `--repl-style`, `--theme`, `--theme-file`, `--once`,
`--width`, `--height`, `--color`, `--color-profile`, `--print-skin` and
`--bridge`. Set `AUTOMATA_REDUCED_MOTION=1` to disable the caret blink and
streaming spinner while keeping static status text.

When no `--style`/`--theme` flag is passed, saved appearance preferences win
over the Go plugin's `default_style` and `default_theme` (Ayu Slate); explicit
flags always win. Seventeen skins
ship with matching themes: `ayu-slate` (default), `paper-editorial`,
`phosphor-lab`, `orchid-blueprint`, `nord-fjord`, `gruvbox-cabin`,
`solarized-daylight`, `tokyo-signal`, `mono-press`, `ember-atelier`,
`cobalt-ledger`, `rose-dusk`, `verdant-field`, `base16-tomorrow` (Base16
pass-through), `atrium` (paired with `catppuccin-latte`), `foundry` (paired
with `ember`) and `nocturne` (paired with `rose-pine`). The legacy `loom`,
`folio` and `signal` styles remain as layout aliases. Terminal and REPL cell presentation is independently selected with `--repl-style notebook|ledger|instrument`, `AUTOMATA_TUI_REPL_STYLE`, or `StyleSpec.repl_style` (`notebook` card strips by default, `ledger` flat editorial rules, `instrument` dense split with gutter).

## Views and navigation

Every session exposes six real views, each with its own selection, scrolling
and footer hints:

| View             | Shortcut | Content and actions                                                                                                                                                                                                                                                                                                                                                                                                                                             |
| ---------------- | -------- | --------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| Conversation     | `Alt-1`  | Transcript, composer, draft/history/search, permission controls, error banner                                                                                                                                                                                                                                                                                                                                                                                   |
| REPL / Terminals | `Alt-2`  | Terminal transcript with a TERMINALS switcher (status/unread/read-only), per-terminal run boundaries, structured output/diff/table/markdown cells, bounded event rendering, REPLAY & JOURNAL browser and observer read-only mode. `Up`/`Down` or `[`/`]` selects a terminal, `f` opens the fork modal, wheel/PgUp/PgDn scrolls. Legacy fixture snapshots render archived cell metadata; active sessions use terminal views.                                     |
| Context          | `Alt-3`  | Exact per-turn/round context messages with token estimates and provider-reported prompt/completion totals. Labeled outline chips (`System instructions`, `Tool surface`, `REPL-Tools`, `User context`, `Agent context`, `Context parts`) mark blocks: `Up`/`Down` or clicking jumps labels and entries, `Left`/`Right` switches rounds, wheel/PgUp/PgDn scrolls. Injected instruction fragments are folded into Context; there is no separate Instructions tab. |
| Symbols          | `Alt-4`  | Symbols register automatically from REPL cells per terminal with name, kind, source byte size, UTC timestamp, owning cell, signature and note. `Left`/`Right` (or `[`/`]`) switches terminal, `Up`/`Down` selects a symbol, `Enter` jumps to its cell, and `n` sends `annotate_symbol`.                                                                                                                                                                         |
| Subagents        | `Alt-5`  | Live delegated child runs from `ai.agents.spawn`/`wait`/`status`/`list`/`cancel`: role, task, model, tokens/elapsed, state, bounded summary or error and trace. `Enter` toggles the trace; `s` or `[ Stop ]` sends `stop_subagent`.                                                                                                                                                                                                                             |
| Debug raw        | `Alt-6`  | Top-anchored, line-numbered, read-only snapshot JSON highlighted with the AST JSON palette (keys, strings, numbers, constants and punctuation use the theme's syntax roles); `j/k`/`Up/Down`/`PgUp/PgDn`/`g/G` scroll, `Ctrl-F` filters lines and `n/N` or `Alt-N` cycles matches                                                                                                                                                                               |

The composer accepts `/pause` and `/resume` to pause the harness at its next
model or tool boundary and wake it again; while paused, new prompts queue. A
served session keeps running after a plain model answer until the model signals
an explicit stop (the `ai.operator.stop` capability or a standalone `STOP` /
`EXIT` / `QUIT` / `DONE` command line), bounded by the turn/token limits and
the 24-turn continuation cap.

The composer accepts `/goal <objective>` to set an active session goal,
`/goal set [--tokens N] [--turns N] <objective>`, `/goal pause`,
`/goal resume`, `/goal clear`, `/goal complete <evidence>`, `/goal status` and
`/goal help`. The `/goal` command and its sidebar rendering are owned by the
Go `goal` plugin (`plugins/goal`), which returns the typed `goal_action` host
effect and draws the Goal panel (objective, status, token progress bar, turns
and evidence) through the plugin sidebar.

Conversation messages render as bubbles with Markdown source tracking. Clicking
a message opens its action modal: Revert to here, Fork from here, Copy markdown
and Close; dragging over the same message selects text instead. Queued prompts
render in the same bubble shape as sent messages: pending items show a
`You · queued · next turn` / `next model round` header with `[ Edit ]` and
`[ Cancel ]` controls (Edit moves the prompt back to the composer), and a
claimed item renders as `You · sending to model` with raised styling until the
transcript message replaces it.

A valid implementer closing (the JSON object the role prompt asks for) renders
in the Conversation transcript as a **Closing** block: prose before a trailing
fenced closing is kept above the heading, the summary as markdown follows, then
Suggestions and Questions lists only when they are non-empty. The raw JSON
streamed for that answer is replaced; an answer that is not a closing stays
plain text.

### Transcript density: REPL cells and show blocks

REPL cells collapse to a compact header by default in the TUI Conversation and
REPL/Terminals views, as well as in the Web and GUI transcripts. A folded header
shows the cell state, identifier, duration, rerun action and an output summary
(for example `2 stdout lines · result · traceback`); clicking the header or the
view's keyboard toggle expands the whole cell body (code, stdout, result,
traceback, annotations and structured cells). Failed cells open automatically,
running cells show a bounded live tail while collapsed, and empty cells have no
toggle. Collapsed rendering never truncates snapshot data: expansion is UI state
per session, cleared on session switch, and hidden body text is not selectable
or copyable.

Every surface also provides a global cell toggle: `Alt-O` in the TUI (and the
`Toggle all REPL cells` palette action), and an `Expand all cells` /
`Collapse all cells` button in the Web and GUI transcript or terminal headers.
The same state keys transcript cell ids/`cell:{n}` and terminal runs as
`run:{terminal_id}:{run_id}`.

All `show` blocks render their typed body automatically, including
context-targeted and context-only shows. Context metadata (`context [label] ·
kind · chars`) renders as an always-visible header badge; show bodies are never
hidden behind a disclosure. Sections, system blocks and thoughts keep their
existing collapse behavior.

Mouse wheel scrolling always follows the terminal convention: wheel-up moves
toward earlier/top content and wheel-down toward later/bottom content in every
view (Conversation, REPL, Context and Debug raw), with offsets clamped to the
content. Navigation works from the keyboard (`Alt-1..6`, `Ctrl-Tab`,
`Ctrl-Shift-Tab`), the command palette (`Go to tab: ...`, `Next tab`,
`Previous tab`) and mouse clicks on the top tabs or the Orchid vertical rail.
Tab labels show live counts
for terminal runs/events, context rounds, symbols and subagents. Views with
no data show explicit empty states (`No symbols in terminal main yet`, etc.).

## Workspace tabs, path and plugin sidebar

The row below the header is the horizontal **open session tab strip** for the
current workspace, separate from the daemon's living `sessions` list
(`open_sessions` in the snapshot). Tabs have adaptive widths (min 8, default
22, max 32) with `‹N` / `N›` overflow markers and the active tab stays visible.
Clicking a tab switches session and `+ new` creates one. `Ctrl-R` (or
`Alt-R`) renames the hovered session tab, or the active tab when the pointer is
not over one. Hovering a tab reveals
`✕`, middle-click closes it without selecting, `Alt-W` or palette "Close session
tab" closes the active tab, and closing never deletes the session. Closing the
active tab selects the right neighbour else the left; closing the last tab shows
the empty "No open session tab" state so `Ctrl-P` → Sessions can reopen one.
Sessions manager `Enter` reuses an existing tab or opens a closed session in a
new tab; a bounded recently-closed stack is available from palette "Reopen
closed session tab". Long active titles reveal their suffix with a width-aware
marquee (disabled by `AUTOMATA_REDUCED_MOTION=1`; the Sessions modal wraps the
selected full title). The
sidebar renders the workspace name and branch, a default Subagents summary
from the snapshot, any panels a UI plugin contributes through its control
document (`sidebar`: `[{id, title, items[]}]`), and the context meter. Every
plugin panel header is a clickable collapse toggle (`▾ Title` / `▸ Title (N)`)
backed by `ViewState::collapsed_panels`; collapsed panels keep their header
and hide their items while showing how many are folded. Plugin item states render with semantic glyphs and
roles (active, done, blocked, paused/pending). The
header drops the workspace and branch when the sidebar already shows them and
the pinned plugin summary is omitted when contributed panels are rendered, so
each piece of information appears once. The bottom row shows the absolute
workspace path once (footer right on every skin); clicking it opens the
"New session in workspace" dialog so a session can be created in another
checkout. The footer context label is only drawn when no sidebar, rail or
inspector already shows the context meter.

In live daemon mode the TUI's own keys and mouse drive the same contract as
the fixture: Ctrl-N creates, Ctrl-R or Alt-R renames the hovered (or active)
session tab, Alt-X or the palette sessions manager deletes, top session tabs
switch, Alt-S cycles all plugin skins,
palette plugin style/theme commands and Alt-G plugin actions apply, the
provider flow discovers models and clears edited base URLs with Ctrl-U, and
the composer edits and submits prompts. The daemon adapter forwards
`rename_session`, `delete_session` and `provider_connect` and accepts every
bundled and plugin style name.

## Composer, pickers and motion shortcuts

| Action                       | Default key / mouse                                                                                         |
| ---------------------------- | ----------------------------------------------------------------------------------------------------------- |
| Send prompt                  | `Enter` or click `[ Send ]`                                                                                 |
| Choose effort level          | `Ctrl-T` or click the effort chip                                                                           |
| Cycle agent Plan/Build       | `Shift-Tab`                                                                                                 |
| Choose model                 | `Alt-M`, click the model chip, or palette "Model: choose configured model"                                  |
| Cycle configured models      | `F2`                                                                                                        |
| Open model picker            | `Alt-M` or click the model chip                                                                             |
| Open agent picker            | click the agent chip                                                                                        |
| Choose theme (live preview)  | `Alt-T` or palette "Theme: choose theme"; `Enter` apply, `Esc` revert, `e` edit copy                        |
| Choose skin layout           | `Alt-S` (cycle) or palette "Style: choose style"                                                            |
| Connect provider credential  | palette "Provider: connect credential" (provider id then masked key)                                        |
| Run plugin keybinding action | plugin-provided default key (for example `Alt-G`), palette "Plugin: ..." or user `plugin_bindings` override |

Composer chips and pickers are driven by semantic hit regions produced by the
renderer (`render_snapshot_view_frame` returns a `HitMap`), not by literal text
search. Picker rows are clickable and keyboard navigable; the model picker is
filterable by typing and shows provider, context window, effort levels and
credential presence. Agent ids are `plan` and `implementer` (displayed as
`Plan` and `Build`). `Ctrl-T` is effort, not layout cycle: skins moved to
`Alt-S`.

Motion is event-driven. The composer caret blinks every 530 ms only while the
draft is non-empty and resets on every key press; streaming shows a fixed-width
spinner and elapsed seconds in the footer; hover/pressed/focus styles use
palette roles (not colour alone). Frames are wrapped in synchronized output
(`CSI ?2026h` / `CSI ?2026l`) when a repaint happens, and idle frames emit no
ANSI. `AUTOMATA_REDUCED_MOTION=1` pins the caret steady and freezes the spinner.

### Composer growth and Ctrl-P menus

The composer wraps the draft across rows and grows vertically (up to eight
input rows, then scrolls to keep the cursor visible) so long prompts and
explicit newlines are never truncated. `Alt-Enter`, `Shift-Enter` or `Ctrl-J`
inserts a newline; `Enter` sends. Up/Down move between lines of a multiline
draft and fall back to history at the edges.

The command palette (`Ctrl-P`) includes:

- `Sessions: manage sessions` - a session manager sorted by modification time
  and grouped by day (`Today`, `Yesterday`, date). List mode owns arrows /
  `Enter` switch / `n` new session / `d` twice to delete (first `d` arms a
  visible confirmation for two seconds, any other key or `Esc` disarms it). `/`
  (or `Ctrl-F`) focuses the filter; `Enter` returns to list mode and `Esc` leaves
  filter mode before closing. Selection is tracked by session id and moves to
  the nearest surviving neighbour after deletion.
- `Theme: choose theme (grouped)` and `Style: choose style (grouped)` -
  selectors grouped into Dark/Light sections, with the group headers skipped
  by keyboard and mouse selection.
- `Background: transparent background (on/off)` - toggles transparent canvas
  rendering for the active theme and saves the choice. Modals, pickers, the
  palette, selection rows, diff tints and bubbles keep their surface
  backgrounds; only the canvas `bg` role is dropped so the terminal
  background shows through.
- `Providers: connect or add provider` - the known-provider catalogue plus a
  custom-provider flow (id, base URL, API key). Connecting discovers models
  automatically from the OpenAI-compatible `/models` endpoint (or the fixture
  catalog), stores the key only through the secure credential store, masks it
  in the UI and never puts it in the action log. The discovered models are
  offered in a picker.

### Session naming and kernel supervision

New sessions are named by a configurable Go plugin template
(`plugin_control.session_naming.template`, default
`{workspace} - {topic}`): the day is the three-digit day of
year and the first prompt asks the active provider/model for a short topic,
replacing the placeholder topic while preserving the template. A deterministic
prompt-word fallback is used when the provider is unavailable, errors or
returns nothing usable, and a custom template can be supplied through the
plugin control document.

The daemon keeps one persistent kernel per session. It starts automatically
when the harness attaches (`kernel.status` probes and starts it), survives
across prompts and `session.repl` cells, and is restarted automatically when
the runtime fingerprint changes or the process crashes. Launch failures,
kernel errors and hard crashes are exposed through `kernel.status` and shown
in a dismissible `Kernel error` / `Kernel crashed` popup in the TUI (a crash
while the process is killed is reported and the kernel is relaunched).

Session kernels and `bash()`/`proc.bash` children receive an allowlisted user
shell environment (shell, locale, XDG and toolchain path variables; never
provider keys or ambient secrets). The session sandbox adds read-only and
read-execute grants for user tool and config paths derived from that
environment (for example `PATH` tool directories, `~/.gitconfig` and
`~/.config/git`, cargo/rustup/uv tool homes), while `$HOME` itself and
credential stores such as `~/.ssh`, `.git-credentials` and
`.config/automata/credentials.toml` stay denied. `$HOME` is never writable;
uv caches are redirected under the session state directory.

## Syntax highlighting, diffs and themes

Code is highlighted from tree-sitter ASTs for Python, Rust, TypeScript/
JavaScript, JSON, Bash, C/C++, Luau and GLSL, with lexical fallback for unknown
languages. Markdown fenced code blocks pick their language from the fence tag.
Roles follow standard capture names (`keyword`, `keyword.control`, `string`,
`string.escape`, `comment`, `comment.doc`, `number`, `constant`, `function`,
`function.method`, `type`, `type.builtin`, `variable`, `variable.parameter`,
`attribute`, `operator`, `punctuation`, `markup`, `tag`, `special`) and resolve
through longest-prefix fallback. Each role has a foreground colour plus bold,
italic, underline, dim and reverse attributes; every bundled theme resolves 20
distinct role signatures, disambiguating roles whose palette colours collide.

Unified diffs are parsed per file and hunk: old and new sides are reconstructed
separately, tree-sitter highlighted in context, and mapped back to display
lines. Added/removed lines keep `+`/`-` gutters and tinted diff backgrounds while
tokens retain their syntax styles; hunk headers use accent styling. Attached diff
artifacts in transcript blocks use the same renderer. Debug Raw, REPL raw JSON,
fenced blocks in transcript/user/context/instruction text, symbol signatures and
raw diff lines all route through the same AST/theme-syntax pipeline; languages
without a bundled grammar use the documented theme-role lexical fallback rather
than plain semantic colours.

Theme, skin and transparent-background choices are persisted in
`$XDG_CONFIG_HOME/automata/tui/preferences.toml` (falling back to
`~/.config/automata/tui/preferences.toml`). The file is TUI-owned: it sits in a
`tui/` subdirectory because top-level `*.toml` files in `~/.config/automata`
belong to the layered configuration schema. Startup precedence is explicit CLI
flags, then saved preferences, then plugin defaults, then style-derived
fallbacks; a malformed preferences file is reported and falls back to defaults
instead of blocking launch. The choice is saved only on a committed action
(picker `Enter`, style cycle, theme editor save, plugin style/theme command or
the palette transparency toggle), never during live preview or `Esc` revert.

Transparent background is a renderer mode, not a theme field, so every bundled,
plugin and custom theme supports it. It follows per-widget rules: the title bar
(all header styles), composer input body, side panel/rail/inspector, terminal transcript/REPL raw views
and context collapsible boxes render without a background, while workspace
session tabs, modals, pickers, palette, selection rows, chips/buttons, bubbles,
diffs and status badges stay opaque. Text colours are unchanged and contrast
depends on the terminal background behind the TUI.

The theme picker (`Alt-T` or palette) applies live previews over the current
skin, with `Enter` committing and `Esc` restoring. Press `e` to edit a copy:
`Up`/`Down` picks any of the 16 semantic roles or 20 syntax roles, `Enter` edits
the colour (syntax roles accept `#rrggbb` plus `B I U D R` flags), `b/i/u/d/r`
toggles syntax attributes, and `s` saves a user theme under
`$XDG_CONFIG_HOME/automata/skins/` (round-trippable TOML with `syntax_styles`)
and reloads the catalogs. Skin and theme are independent: changing a layout skin
never silently replaces the selected theme.

Context usage is projected from provider-measured tokens for the last settled
model call and the configured model window; before a measurement the footer
shows `ctx ?`, and the Context view shows the measured breakdown (input, cache
read/write, output, source) above captured rounds. Session totals are never
accumulated into the window percentage.

## Skins

A skin is data: a palette plus a layout/chrome recipe. The Go plugin owns the
catalogue (`plugins/automata-ui/design`); the Rust renderer has no style-name
branches and paints any skin from the document.

| Skin                 | Chrome and layout                                                                                                  | Palette                                            |
| -------------------- | ------------------------------------------------------------------------------------------------------------------ | -------------------------------------------------- | ------------------------------------------------ |
| `ayu-slate`          | Bar header, inline tabs, panel sidebar, boxed composer                                                             | `#0b0e14` canvas, `#59c2ff` cyan accent            |
| `paper-editorial`    | Editorial masthead, underline tabs, no sidebar, centered 104 columns, rule composer, bare code                     | Warm paper `#f3eee5`, `#b4552d` terracotta accent  |
| `phosphor-lab`       | Reverse-video numbered tabs, log sidebar (`// WORKSPACE`), line-numbered transcript, double rules, left user block | `#07100c` CRT, `#72f29b` phosphor, `#ffd166` amber |
| `orchid-blueprint`   | Field header, vertical view rail, persistent right inspector, box composer                                         | `#0d0f1e` violet, `#b18cff` accent, `#4fe3c1` mint |
| `nord-fjord`         | Underline tabs, hairline dividers, spacious density, bar footer, left user block, bare code                        | Arctic `#2e3440`, `#88c0d0` frost                  |
| `gruvbox-cabin`      | ASCII chrome (`*`, `Y`, `->`, `                                                                                    | `), ASCII dividers, bar footer                     | Warm `#1d2021`, `#fabd2f` amber, `#b8bb26` green |
| `solarized-daylight` | Editorial masthead on light paper, centered 108 columns, hairline rules                                            | `#fdf6e3` base, `#1a6fa8` blue accent              |
| `tokyo-signal`       | Pill tabs, no dividers, geometric glyphs                                                                           | Indigo `#1a1b26`, `#7aa2f7` neon blue              |
| `mono-press`         | No sidebar, braille markers, compact density, bar footer, attribute-only hierarchy                                 | Pure monochrome `#0a0a0a`/`#f2f2f2`                |
| `ember-atelier`      | Field header, no dividers, no sidebar, plain composer, spacious density                                            | Warm charcoal `#17110e`, `#ff9d5c` ember           |
| `cobalt-ledger`      | Compact 24-column sidebar, double rules, bar footer, minimal glyphs                                                | Deep cobalt `#0b1220`, `#4da3ff` blue              |
| `rose-dusk`          | Pill tabs, hairline dividers, rounded box composer                                                                 | Mauve `#191724`, `#c4a7e7` lilac                   |
| `verdant-field`      | Underline tabs, spacious density, bar footer, left user block                                                      | `#0e1712` field, `#4fd18b` green                   |
| `base16-tomorrow`    | Standard bar/inline layout with a Base16 palette                                                                   | Base16 Tomorrow slots                              |

The Orchid inspector shows active view, session status/model/effort, context
window meter, changed files, recent activity and plugin status. At narrow widths
the rail collapses to top tabs and the inspector disappears. All skins respect
the 60x16 terminal floor and wide glyphs.

### Chrome vocabulary

Every skin selects from a small fixed vocabulary; adding a skin needs no Rust:

- `header`: `bar`, `editorial`, `instrument`, `fields`
- `tabs`: `inline`, `underline`, `numbered`, `pills`, `rail`
- `divider`: `rule`, `hairline`, `dashed`, `double`, `ascii`, `none`
- `sidebar_style`: `panel`, `log`, `plain`, `rail`, `none`
- `composer`: `box`, `rule`, `plain`
- `footer`: `plain`, `bar`
- `density`: `compact`, `comfy`, `spacious`
- `glyph_set`: `geometric`, `minimal`, `ascii`, `braille`
- `bubble`: `right`, `left`
- `code_style`: `ruled`, `bare`
- `line_numbers`, `upper_labels` booleans
- layout metrics: `sidebar`, `sidebar_width`, `sidebar_min_width`,
  `navigation`, `inspector`, `inspector_width`, `content_width`, `footer_hints`

### Colour profiles

Output colour is negotiated once at startup: `--color-profile
truecolor|256|16|mono` or `AUTOMATA_COLOR_PROFILE`; otherwise `NO_COLOR` selects
`mono`, `COLORTERM=truecolor|24bit` selects `truecolor`, `TERM=*256color`
selects `256` and other colour terminals fall back to `16`. `256` and `16`
quantize RGB to the xterm palette; `mono` emits no foreground/background
colours and preserves selection with reverse video (`\x1b[7m`) plus
bold/dim/underline emphasis. `--once` prints plain text in `mono` mode.

## Headless TUI MCP

`automata-tui-mcp` is a stdio MCP server (registered as `automata-tui` in
`opencode.json`) that drives a real TUI process in a PTY with a protocol-aware
headless terminal emulator. No display server, tmux or daemon CLI call is
required: tests launch `automata-tui` directly (optionally against the MCP's
in-process fixture backend) and every UI-visible state change comes from PTY
input. Fixture and clipboard tools are setup/oracle helpers, never action
shortcuts.

The terminal layer tracks negotiated application modes (`bracketed_paste`,
`focus_events`, `mouse_mode`, `mouse_encoding`, `sgr_pixels`,
`application_cursor`, `kitty_keyboard_flags`, synchronized output and cursor
state), captures title/icon, clipboard (OSC 52), links (OSC 8), bells and
unhandled sequences, and answers DA1/DA2, DSR, DECRQM, OSC colour and OSC 52
read queries from the configured colour profile (`fg`, `bg`, `cursor_colour`).
A bounded bidirectional I/O journal records app output chunks, injected input,
terminal replies, resizes, signals, frame commits and clipboard changes.

Tools:

- `tui_open` / `tui_close` / `tui_list` - isolated sessions with temp state,
  deterministic fixture backend (`showcase`, `empty`, `permission`, `streaming`,
  `long`, `error`) or real `backend`/auto-start daemon mode. `tui_close` only
  removes temp `workspace`/`state_dir` directories the session created itself;
  caller-supplied paths are always preserved.
- `tui_keys` - mode-aware named keys/chords and key transitions (`press`,
  `down`, `repeat`, `up`; releases and Kitty CSI-u require negotiated Kitty
  flags), Unicode text, mode-aware bracketed paste, focus-aware raw bytes and
  `settle` (`auto`/`frame`/`idle`/`none`). Control/shift/alt combinations are
  encoded distinctly and arrows/home/end follow application-cursor mode.
- `tui_mouse` - mode-aware SGR or legacy pointer events: move/hover, click
  (1-3 clicks), down/up, drag with intermediate motion cells, all buttons,
  vertical/horizontal wheel and modifiers. Coordinates can be replaced by a
  `text`/`regex` locator, and `force` is an explicit protocol-probe escape.
- `tui_focus` / `tui_clipboard` - focus in/out when DECSET 1004 is active, and
  emulated terminal clipboard get/set/clear used by OSC 52.
- `tui_resize` / `tui_signal` - PTY/grid resize and Unix signals.
- `tui_find` - text/regex search returning match coordinates, width, text and
  cell style for locator-driven clicks.
- `tui_wait` - text/absent/regex, cell/style predicates, cursor position/style,
  title, clipboard, bells, mode predicates, frame sequence, stable/idle screen
  windows and process state; failures include the screen and protocol summary.
- `tui_screen` / `tui_state` / `tui_diff` - grid/ANSI/cells (including wide
  flags and wrapped rows), cursor shape/blink, modes/title/clipboard/bells/
  links/frame metadata, process state, and diffs over cells, styles, cursor,
  metadata and rows.
- `tui_frames` / `tui_io` - committed frame timeline (synchronized updates are
  buffered and committed atomically with seq/hash/timestamps) and filtered I/O
  journal slices.
- `tui_screenshot` - writes `.txt`, `.ansi`, `.json`, `.svg` and deterministic
  `.png` artifacts for the live screen or a selected timeline `frame`.
- `tui_fixture` - scenario, patch/step state, plugin control injection, fault
  injection and recorded action log assertions (setup/oracle only).
- `tui_trace` / `tui_replay` - recorded input/mouse/focus/clipboard/resize/
  signal trace and replay.

Example MCP call (JSON-RPC over stdio):

```json
{
  "jsonrpc": "2.0",
  "id": 1,
  "method": "tools/call",
  "params": {
    "name": "tui_open",
    "arguments": {
      "fixture": "showcase",
      "cols": 160,
      "rows": 44,
      "style": "ayu-slate",
      "theme": "ayu-slate"
    }
  }
}
```

## Interaction path coverage and fault testing

```sh
bash tests/tui/mcp.sh
# or individually:
python3 tests/tui/mcp.py      # scenario groups through the real PTY/MCP
python3 tests/tui/mcp_complete.py # mode-aware input, locators, wait, frames, probe
python3 tests/tui/explore.py  # model paths + vocabulary audit + coverage
python3 tests/tui/fuzz.py 8 18 # seeded state-machine fuzzer
python3 tests/tui/faults.py   # 14 injected defects must be caught
bash scripts/tui-mutants.sh   # scoped cargo-mutants campaign (custom.rs)
```

The interaction model lives in `tests/tui/model/interactions.json` and covers
launch, keymap/input, composer, overlays, transcript/scroll, sessions/sidebar,
permissions, themes/styles/resize/colour, backend, mouse, CLI, tabs, views,
the four original presets, the `skins` category and the `interaction` category
(composer pickers, clicks, theme editor, plugin keys). The explorer passes 65/65
paths with 278/278 modeled transitions, 0 unmodeled transitions and 100%
transition coverage, and writes
`tests/tui/artifacts/mcp/coverage.md/.json`; it fails on missing categories,
uncovered keymap fields, failed paths or unmodeled transitions. Faults are
exposed only in debug builds through `AUTOMATA_TUI_FAULT` and are never enabled
by default; the campaign includes tab, resize, subagent-stop and plugin-default
faults.

Screenshot evidence:

- `tests/tui/artifacts/mcp/styles/style-<skin>-<view>.png` - 17 skins x 7
  views through the real TUI MCP (text, ANSI, JSON, SVG, PNG alongside).
- `tests/tui/artifacts/mcp/styles/narrow-<skin>-80x24.png`,
  `no-color-paper-editorial.png`, `profile-256.png`, `profile-16.png` and
  `profile-mono.png` - narrow, `NO_COLOR` and colour-profile checks.
- `tests/tui/artifacts/mcp/explorer/` - per-path explorer screenshots.
- `tests/tui/artifacts/mcp/fuzz/` - seeded fuzzer frames.

## Skins, themes and user packs

The Go design catalogue is the source of truth. `go run ./plugins/automata-ui/cmd/emit`
writes `crates/automata-tui/src/bundled_skins.json`, which the TUI embeds as its
no-plugin fallback; `go test ./...` in `plugins/automata-ui` and the Rust
`go_plugin` integration test both fail if that file drifts from the Go catalogue.

`automata-tui --print-skin NAME` prints a self-contained TOML skin you can edit:

```toml
schema = 1

[style]
name = "my-night"
label = "My Night"
sidebar = true
header = "bar"
tabs = "pills"
divider = "hairline"
sidebar_style = "panel"
composer = "box"
footer = "bar"
density = "comfy"
glyph_set = "minimal"
bubble = "right"
code_style = "ruled"

[theme]
name = "my-night"
label = "My Night"
dark = true

[theme.tokens]
bg = "#101418"
accent = "#ff00aa"
# ... all semantic roles
```

Drop skin files (`.toml`, `.json`, combined `style`+`theme`, style/theme
wrappers, or Base16 scheme `.yaml`) into either discovery directory:

1. `$XDG_CONFIG_HOME/automata/skins/` (or `~/.config/automata/skins/`)
2. `<workspace>/.automata/skins/`

Explicit `--style-file`, `--repl-style` and `--theme-file` (or `AUTOMATA_TUI_STYLE_FILE` /
`AUTOMATA_TUI_THEME_FILE`) load on top as before. User definitions are locked so
a plugin cannot overwrite them. In the plugin-controls modal (`Alt-C`) pressing
`r` reloads the bundled, explicit and discovered skins from disk without
restarting the TUI.

Base16 pass-through: a Base16 YAML scheme such as
`tinted-theming/schemes/base16/gruvbox-dark.yaml` placed in a skins directory is
imported as `base16-<filename>` using `base00`..`base0F`. Themes may also carry
an inline `base16` map in JSON/TOML. Base16 roles map `bg=base00`,
`surface=base01`, `surface_raised/border/selection=base02`, `faint=base03`,
`muted=base04`, `text=base05`, `danger/diff_remove=base08`,
`warning=base0A`, `success/diff_add=base0B`, `link=base0C`,
`accent/focus=base0D`, `keyword=base0E`, `number/constant=base09`.

Theme files start from a bundled base and override semantic or syntax roles, or
declare `base16` slots. Unknown roles, malformed colours and low-contrast pairs
are rejected before raw mode is entered. Style, theme and plugin documents are
validated atomically.

## Plugin control interface and Go-owned design system

Plugins are discovered from layered `.automata/plugins/<name>/plugin.toml`
directories: the workspace, each parent directory, the global
`$XDG_CONFIG_HOME/automata/plugins/` directory and the bundled `plugins/`
root, with the nearest layer winning for the same plugin name and shadowed
copies recorded. An installed prefix serves bundled plugins from
`<prefix>/lib/automata/plugins/`. See `docs/extensions.md` and
`docs/install.md` for the manifest and install layout.

UI plugins declare the `ui:control` capability and register controls in
`plugin.register`. The Rust plugin host exposes `PluginHost::ui_control(action)`;
the bundled Go plugin (`plugins/automata-ui/design`) answers `ui.control` with
`version: 2`, `label`, `default_style`, `default_theme`, `styles`, `themes`,
`key_hints` and `panels`. All 17 styles and 17 themes come from Go; each style
carries the chrome vocabulary above and each theme carries semantic tokens or a
`base16` map.

`ui.control` actions: `describe` (default document), `apply` with `style` and/or
`theme` to record the active skin, `preview` with `skin` to return the resolved
layout, swatch roles and a miniature ANSI render, and `skins` to list names.
The web/daemon snapshot projects `plugin_control`; the TUI validates it
atomically, applies plugin defaults only when the user did not pass explicit
`--style`/`--theme`, and exposes plugin styles/themes in the command palette.
Selecting a plugin style switches to its matching theme when present. Plugin
hints appear in help, and `Alt-C` opens the plugin controls modal (`r` reloads
user skins). Without a plugin document the modal and palette still expose the
seventeen bundled skins. Invalid plugin documents show a dismissible error banner
and leave the previous catalogs active; a plugin style/theme cannot overwrite a
user definition.

## Plugin keybindings and command layers

Plugins may declare executable `keybindings` in `plugin.register` (capability
`ui:keys`): each entry has a namespaced `id`, `label`, optional `context`
(`global` or `conversation`) and default `keys`. Pressing a bound key dispatches
through a new `ui.action` plugin RPC with `{id, context}`; the plugin returns a
`effects` array from a closed host-effect set: `apply_style`, `apply_theme`,
`notify`, `open_pane`, `palette_command` and `goal_action` (the typed
`session.goal` operation used by the bundled Go `goal` plugin). Unknown effect
kinds or extra fields are refused, and plugin calls keep the host's timeout and
restart isolation.

Precedence is **built-in > user keymap > plugin defaults**. Plugin defaults that
collide with built-ins never fire; every plugin action stays in the command
palette and plugin-controls modal with its key label. Users can bind a plugin
action explicitly in their keymap file with:

```json
{
  "plugin_bindings": {
    "automata-ui.cycle-theme": "alt+q"
  }
}
```

Binding a plugin action in `plugin_bindings` disables its default key; when a
plugin is reloaded, disabled or unloaded its registered commands/keybindings
disappear atomically. The bundled Go `automata-ui` plugin registers `Alt-G`
(cycle plugin theme), `Alt-V` (plugin status notice) and `Alt-B` (open plugin
pane); the bundled `automata-goal` plugin registers the `automata-goal.command` action behind
`/goal` and contributes the Goal sidebar panel. The web/daemon snapshot
projects `plugin_control.keybindings` from the live plugin registration.

## Conversation ergonomics

- **Jump to current.** Scrolling up detaches the conversation from the live
  edge without moving the reader's anchored top line when new output arrives.
  A status-row [ Jump to current ] button (plus Ctrl-End and the palette
  command "Jump to current message") returns to the newest content and resumes
  following. New output while detached changes the button to
  "Jump to current · new".
- **Queue.** Pressing Enter while a run is active queues the prompt instead of
  returning the busy error. Queued prompts appear in a distinct QUEUED strip
  between the transcript and composer, labelled next turn or next model
  round, never as already-sent transcript blocks. The composer shows a
  clickable delivery-mode chip while busy, and the palette command "Queue:
  toggle delivery mode" switches between them; next model round prompts are
  delivered as user turns after the current tool batch and paused if the run
  ends first. The daemon owns durable item IDs, FIFO order, write-ahead
  dispatch claims, failure/cancel/recovery pauses and restart recovery.
  Palette commands take the next prompt back into the composer, resume a
  paused queue and clear the queue. Ctrl-Enter (rebindable as send_now),
  Alt-Q to toggle delivery mode, Alt-E to rewind, Alt-U to undo a rewind, or
  the palette command "Submit: stop active run and send draft now" cancels the
  active run and dispatches the current draft once it settles, instead of
  queueing it. Claimed QUEUED strips show the dispatch-time model/effort,
  agent and evaluated permission-policy fact.
- **Rewind conversation.** The palette command "Rewind conversation to a
  message…" lists only complete message boundaries. Confirmation states how
  many later messages will be hidden and that workspace files and kernel state
  are unchanged, captures the conversation revision, and pauses the queue.
  The palette also offers "Rewind conversation and restore workspace…", which
  uses a Git tree checkpoint captured before each submitted/queued prompt and
  restores it with read-tree --reset -u on confirmation. The confirmation and
  result state the limits: tracked and untracked files captured at that message
  are restored; untracked files created later remain; ignored files, submodule
  contents and effects outside the workspace or of external commands are not
  restored, and kernel state is unchanged. The daemon trims future model context at a tool-cycle-safe boundary, drops
  hidden compaction summaries, records an append-only rewind fact, and refuses
  stale confirmations. Hidden events stay visible in the Debug Raw archive.
  "Rewind: undo last rewind" restores the prefix until new conversation content
  exists; "Session: fork from a message…" creates a new branch session.
- **Selection and clipboard.** Dragging over read-only text selects visible
  cells with the theme selection colour and suspends auto-follow so streaming
  does not move the selection. Selection is clipped to the active content
  rectangle (conversation text, REPL or other view content) so sidebars,
  headers, footers, gutters and borders are never highlighted or copied.
  Conversation rows carry Markdown source ranges, so copying a selection over
  messages yields the Markdown source of the selected blocks (joined with a
  blank line) instead of rendered decorations; a plain click on a message opens
  its action modal while dragging over it still selects text. Double-click selects a word, triple-click
  selects the visual line, Shift-click extends, and Shift with
  arrows/Home/End/PageUp/PageDown extends from the current focus; Ctrl/Alt with
  Shift+Left/Right extends by word. Plain movement collapses a selection; the
  footer shows the selected character count. With copy on select enabled
  (default; persisted in preferences and toggled with "Selection: toggle copy
  on select"), releasing a drag copies immediately. Ctrl-C or Ctrl-Shift-C
  copies a selection; palette commands copy the last assistant Markdown source
  or first fenced code block. Copied text is control-character sanitized.
  Local copies use wl-copy/xclip/xsel/pbcopy when present and fall back to
  OSC 52 with an explicit status message. Optional Kitty OSC 5522 arbitrary-data
  write/read packet helpers exist and AUTOMATA_TUI_CLIPBOARD=kitty selects the
  write path for text copy; baseline paste never requires Kitty.
- **Paste and attachments.** Ctrl-V starts a clipboard worker thread that reads
  MIME offers asynchronously, snapshots a PNG/JPEG, MP4/WebM video or local
  text/uri-list file offer into owned bytes before the offer can change, and
  applies it on the UI loop; upload jobs go to the daemon content-addressed
  session attachment store, inserting an @attachment:<digest> (name) mention, never
  base64 in the draft or events or a /tmp path fallback; otherwise it pastes
  sanitized text. Palette commands can re-run the clipboard media/file attach
  path or open an attach-file modal to upload a local path through the
  attachment protocol. Ctrl-Shift-V is the plain-text path. A lone pasted existing
  file path becomes an @path mention. The draft attachments modal shows stored
  type, name, size and per-item removal; Enter fetches the stored bytes into a
  cell-safe preview modal with bounded PNG/JPEG/WebP decoding, bounded
  single-frame ffmpeg video poster extraction, exact byte/dimension disclosure
  and explicit metadata-only notices when a decoder or poster is unavailable;
  provider image preflight refuses non-vision models before
  a run starts. Non-image attachment mentions are rewritten into explicit
  "attached generic file … not watched by the model" labels so video and
  documents never masquerade as understood media. The composer supports Ctrl/Alt word
  movement and word deletion in addition to Home/End, Ctrl-A/E, Ctrl-U/W and
  multiline vertical movement, grapheme-safe left/right/backspace/delete,
  combining-mark word selection and grapheme-snapped composer click carets.
  Shared automata_ui::selection SourceSelection models selections as source byte
  ranges independent of wrap/screen rows, with Unicode grapheme/word boundary
  helpers used by the TUI source-range selection endpoints and draft editing.
- **State feed.** The interactive client starts a background StateFeed over `/api/tui/events`, a compact `{epoch, revision}` signal stream. It fetches `/api/tui/state` only when the signal names a revision it does not already hold, so full snapshots are never parsed or cloned once per daemon event. `/api/events` remains the full-snapshot stream for web clients; `/api/health` is the TUI's cheap revision fallback after a lagged marker or broken connection, and `/api/state` polling remains only the startup/recovery fallback. Queue items, attachment metadata, rewind targets/visibility and transcript reasoning/closing projections come from the shared automata_ui::projection domain layer consumed by both the web adapter and the TUI.
- **Rendering.** Headings, paragraphs, emphasis, inline code, links (destinations
  shown as text, never clickable OSC 8 from untrusted output), ordered/task
  lists, nested lists, blockquotes, rules, tables with narrow-width stacked
  fallback, and fenced/indented code blocks render with syntax highlighting.
  Markdown is parsed once through pulldown-cmark (CommonMark + GFM tables,
  task lists and strikethrough) into automata_ui::markdown blocks and inline
  spans carrying source byte ranges; rendered rows/cells map back through the
  shared source-range selection model, source/code copy actions use those
  ranges, and incomplete streaming output stays safe. Completed Markdown block flows are
  cached by content/width/theme/style across frames while a changed open block
  replaces its entry in place. Thinking summaries render as
  collapsed, expandable live blocks with duration, distinct from encrypted or
  unavailable reasoning labels.

## Ergonomics

- Footer hints adapt to width, hide when a style disables them, and show a
  question shortcut while an agent question is pending.
- Composer shows the draft and cursor; supports history (Up/Down), word delete
  (`Ctrl-W`), clear (`Ctrl-U`), Home/End, Delete and bracketed paste.
- Crossterm is the single legacy/enhanced terminal input decoder for the
  interactive TUI and headless PTY runs; decoded keys are classified into
  semantic actions (character/word/line/document movement, extend, delete,
  copy, paste, queue, send-now, rewind, undo-rewind, jump-current) with
  remappable keymap defaults such as move_left, move_word_left, extend_word_left,
  delete_word_back, copy_selection, paste_clipboard and paste_plain.
- `Ctrl-F` searches the conversation transcript (or filters Debug raw lines);
  `Alt-N` / `n/N` cycles matches; Esc clears.
- Agent questions use the same modal controls. Permission prompts are not
  opened: a historical permission block from an old log renders read-only.
- A prompt refused by the daemon with `provider.not_admitted` keeps the draft
  and shows the daemon error banner. The refusal means the bound daemon has no
  admitted provider (missing catalogue entry, approval or credential); fix the
  provider configuration (`automata auth set <provider>` or a local/mock
  entry) and restart the daemon. The TUI itself does not invent a provider.
- `Alt-C` opens plugin controls; `Ctrl-P` provides fuzzy palette filtering for
  sessions, tabs, sidebar, style/theme, search, help, rename/delete and plugin
  actions.

## Terminal-first views and hot reload presentation

Terminal-first sessions use the shared daemon terminal projection: TERMINALS
switcher (state/unread/read-only), per-terminal transcript with collapsible run
cells (collapsed by default, error runs open, running runs show a live tail),
semantic diff/table/markdown cells, bounded event rendering, REPLAY & JOURNAL
browser with generation markers/divergence notes, and observer mode with no
composer/input and fork disabled. Legacy fixture snapshots without terminal
projection are archived/test metadata only; active sessions use terminal views and
`rrepl` was removed (`tool.removed`). Reload events/diagnostics render as
typed status/error banners without replacing active session state.
