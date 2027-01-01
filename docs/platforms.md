# IDE platforms and the ACP-style adapter protocol

Replen ships two editor clients under `extensions/` plus a shared offline
conformance daemon:

- `extensions/vscode/` - VS Code extension (composite webview panel, commands,
  quick actions, diff view, terminal launch, host modal approvals).
- `extensions/jetbrains/` - JetBrains plugin with a pure-Java core client
  (`extensions/jetbrains/core`) and an IntelliJ tool window/action project
  (`extensions/jetbrains/plugin`).
- `extensions/shared/fake_daemon.py` - deterministic loopback daemon fixture
  used by both test suites to prove protocol parity.

## Adapter protocol

Both IDEs speak the daemon's documented JSON-RPC 1.1 protocol
([docs/protocol.md](protocol.md)) over the workspace Unix socket. The IDE
adapter layer is ACP-inspired: the mapping below is the stable contract each
client implements, and `replen-daemon` needs no extra socket or protocol.

| Adapter operation     | Daemon JSON-RPC                                                                                                | Client behavior                                                                                                                      |
| --------------------- | -------------------------------------------------------------------------------------------------------------- | ------------------------------------------------------------------------------------------------------------------------------------ |
| initialize            | `hello`                                                                                                        | validates protocol `1.1` strictly, intersects features (`event.cursor`, `event.filter`, `session.multiplex`), stores server identity |
| session/new or attach | `session.ensure` / `session.create` / `session.resume`                                                         | attaches to one session; resumes by id when configured                                                                               |
| subscribe             | `subscribe` with `from` cursor and `sessions` filter                                                           | registers one subscription per connection; reconnects resume from the stored cursor; unknown event kinds are ignored                 |
| prompt                | `session.prompt`                                                                                               | sends the prompt plus bounded untrusted file/selection context                                                                       |
| cancel                | `session.cancel`                                                                                               | cancels the active run                                                                                                               |
| streaming text        | event `turn.delta` / `reasoning.delta`                                                                         | appends escaped assistant/reasoning items; no inline HTML                                                                            |
| tool/terminal output  | event `tool_call.started` / `tool_call.finished`                                                               | shows tool status and bounded summary in the host output/terminal area                                                               |
| diffs/edits           | event `display` with `kind: diff` (`path`, `created`, `clipped`, `bytes`, `hunks`: `line`, `removed`, `added`) | stores the fact and renders it in a read-only, escaped diff view; never interprets it as raw HTML or patch markup                    |
| approvals             | none                                                                                                           | a policy `deny` is a typed refusal; there is no interactive permission prompt                                                        |
| agent questions       | event `ask.asked` / `ask.answered`, method `ask.answer`                                                        | host quick-pick/input dialog; one explicit `index`, `decline` or `text` answer                                                       |
| workspace trust       | method `workspace.trust.request`                                                                               | shows delta, risks and hashes in a host modal; requires explicit per-artifact choices before `answers` is sent                       |
| diagnostics           | client state + `hello` result                                                                                  | reports socket path, session, cursor, pending approvals/questions and negotiated features; never secrets                             |

File and selection context is an adapter-owned envelope, not a daemon field:
clients prepend a bounded `<<<UNTRUSTED_FILE_CONTEXT file=relative/path>>>`
block with a fenced snapshot or selected text (relative paths only, `..`
refused, 64 KiB cap) and instructions to treat it as data. This mirrors the
LSP-style document/selection snapshot without inventing a second server:
symbol and diagnostic queries inside a run continue to use the daemon's `lsp`
capability. Prompts are capped at 2000 transcript items and 200 KiB per item.

## Socket discovery and authentication

Both clients resolve the daemon socket with the CLI's layer rules:

1. explicit setting (`replen.socketPath` in VS Code, `replen.socketPath`
   project property in JetBrains) or `REPLEN_SOCKET`;
2. `[workspace] state_dir` from the global `~/.replen/config.toml`
   (`REPLEN_HOME`), ancestor `.replen/config.toml` layers and the workspace
   `.replen/config.toml`, with `~/` expansion;
3. `REPLEN_STATE_DIR` fallback;
4. the daemon default `~/.local/state/replen`.

The socket is `<state_dir>/run/replen.sock` and must stay within the
107-byte Unix socket limit. Local socket access uses the daemon's peer UID
check (`SO_PEERCRED`); no bearer token is needed or stored by the IDE clients.
For remote development, use SSH port forwarding or an authenticated remote
listener from PF-07: the socket remains local to the IDE host. Clients never
launch or approve trust for a daemon without an explicit user action.

Start a daemon on the workspace with:

```sh
replen serve --root /path/to/project
```

## VS Code extension

The extension lives in `extensions/vscode` (no npm dependencies; Node 22+ for
tests):

```sh
cd extensions/vscode
npm test        # node --test test/*.test.js (offline fake daemon + mocked vscode host)
npm run lint    # node --check on every source module
npm run package # builds dist/replen-vscode-0.1.0.vsix with Python stdlib
```

Install the built VSIX with `code --install-extension
extensions/vscode/dist/replen-vscode-0.1.0.vsix` (or run the extension from
source with the Extension Development Host). Settings: `replen.socketPath`,
`replen.session` (resume id; empty ensures a session), `replen.executable`.

Commands: Open Panel, Send Prompt, Ask About Selection (editor context/title
menu), Cancel Run, Open Diff View, Review Workspace Trust, Run Task in Terminal
and Show Diagnostics. The panel is a read-only webview with a nonce CSP,
`script-src 'none'` and HTML escaping for every model/file event; approval
controls are never placed in webview DOM where project content could alter
them. All approvals, questions and trust decisions are VS Code host modals.
The terminal command starts `replen run ... --output stream-json` in an
integrated terminal for jobs the user wants to watch as a normal process.

## JetBrains plugin

`extensions/jetbrains/core` is a dependency-free Java 17 client (JSON codec,
socket discovery, Unix-domain-socket JSON-RPC client, event-to-session adapter,
untrusted file context formatter, diff facts and explicit trust/ask/permission
handlers). Its offline conformance test is run by Gradle with no network:

```sh
gradle -p extensions/jetbrains/core --offline check
```

The test (`ProtocolTest`) spawns `extensions/shared/fake_daemon.py`, verifies
socket discovery and JSON round-trips, streams a diff/tool/assistant flow,
proves an ask is not auto-answered before the explicit `permissions.answer`,
checks ask options/answer shapes, exercises explicit trust answers and verifies
a configured secret is redacted from RPC errors.

`extensions/jetbrains/plugin` is the IntelliJ Platform project: it embeds the
core sources, registers the `Replen` tool window factory and the
`Ask Replen About Selection` editor action, and uses Swing/IntelliJ host
dialogs (Allow once / Allow session / Deny, question choice/input, per-artifact
trust confirmations). The IntelliJ SDK is not present in the offline harness,
so local verification covers the core; CI packaging proof uses the standard
IntelliJ Platform Gradle plugin command on a networked runner:

```sh
gradle -p extensions/jetbrains/plugin buildPlugin
# artifact: extensions/jetbrains/plugin/build/distributions/*.zip
```

CI packaging step (workflow remains disabled in pre-production; this is the
documented runner proof):

```yaml
- uses: actions/setup-java@v4
  with:
    distribution: temurin
    java-version: '17'
- run: gradle -p extensions/jetbrains/plugin buildPlugin
- uses: actions/upload-artifact@v4
  with:
    name: replen-jetbrains-plugin
    path: extensions/jetbrains/plugin/build/distributions/*.zip
```

For local debugging once packaged, install the plugin zip from
`Settings | Plugins | Install Plugin from Disk` and open the Replen tool
window. Socket discovery uses the same layers as VS Code; a per-project socket
override can be stored in `PropertiesComponent` under `replen.socketPath` and a
session resume id under `replen.session`.

## Trust, permissions and secret handling

- **No project-file approval path.** Permission asks, agent questions and
  workspace trust are rendered by the IDE host (VS Code modal/quick-pick and
  Swing/IntelliJ dialogs). No workspace file, settings file, model event or
  plugin document can answer them. Dismissing leaves the ask pending for the
  daemon timeout; nothing defaults to allow.
- **Protected controls.** Webviews never carry approval buttons and run with
  scripts disabled; diffs and transcript text are escaped and bounded. The
  daemon remains the authority for policy, budgets and trust pins.
- **File context.** Selected/editor content is clearly marked untrusted and
  bounded; relative paths are validated (no traversal/absolute paths). It is
  sent only on an explicit user prompt.
- **Secrets.** Clients read no provider credential; local socket peer
  credentials are the daemon's check. Both clients redact configured secret
  values and token patterns from RPC errors and logs, keep raw prompts out of
  diagnostics, and tests assert a canary secret never reaches IDE logs or
  webview HTML. Errors shown to the user are typed messages, never request
  frames.
- **Transport.** Only Unix sockets (or an authenticated remote listener via
  SSH/forwarded local socket) are used; clients reject malformed/non-JSON
  frames, enforce the 1 MiB frame bound and validate the exact protocol
  version `1.1`.

## Shared conformance fixture and limitations

`extensions/shared/fake_daemon.py` implements the daemon side of the local
protocol: strict handshake order/version, `session.ensure/resume/list/create`,
`subscribe`, `session.prompt` streaming `prompt.submitted`, `run.started`,
`display` diff, `tool_call.started/finished`, `turn.delta`,
`ask.asked/answer`, `workspace.trust.request` and `session.cancel`. Both the
Node and Java suites run against this same fixture, so session/event/approval
parity is tested identically in both editors.

Limitations stated rather than hidden: the JetBrains IntelliJ plugin packaging
is documented CI proof (core client tests pass offline); Editor UI surfaces are
workspace-scoped and do not yet offer multi-root workspaces, inline inlay diff
editing or remote TLS token entry (use SSH/forwarded local socket). The VS Code
and JetBrains extension packaging is tested with host mocks/fixtures; store
publication is deferred until the owner opens the release gate.
