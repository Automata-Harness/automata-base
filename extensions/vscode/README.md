# Replen VS Code extension

This extension connects the VS Code editor host to a local Replen daemon
over its JSON-RPC 1.1 Unix socket. It streams assistant text, tool output and
structured diff facts from session events, adds selected file context to
prompts, and routes every permission, question and workspace-trust decision to
an explicit VS Code host prompt.

## Commands

- **Replen: Open Panel** connects and shows the transcript and diffs.
- **Replen: Send Prompt** sends a prompt to the active or ensured session.
- **Replen: Ask About Selection** adds the selected text as untrusted file
  context.
- **Replen: Cancel Run** sends session.cancel.
- **Replen: Open Diff View** opens the latest diff fact in a read-only view.
- **Replen: Review Workspace Trust** asks the daemon for the trust delta and
  requires a modal confirmation and explicit multi-select.
- **Replen: Run Task in Terminal** opens an integrated terminal and starts
  `replen run` in stream-json mode.
- **Replen: Show Diagnostics** prints the socket path, session cursor,
  pending asks and negotiated protocol without secrets.

## Security model

- The extension never auto-approves a permission ask, question or trust
  artifact. Host prompts are rendered by VS Code; dismissals leave the ask
  unanswered and the daemon times out.
- Project files cannot grant permissions or trust through this extension.
- Webview HTML is escaped and served with `script-src 'none'` and a nonce
  stylesheet; no model or file text is inserted as raw HTML.
- Configured secrets are redacted from logs and webview text.

## Development

```sh
cd extensions/vscode
npm test
npm run lint
npm run package
```

See `docs/platforms.md` and `docs/protocol.md` for the adapter mapping and
socket discovery rules.
