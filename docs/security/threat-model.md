# Replen threat model and trust boundaries

Date: 2026-12-25. Status: internal working threat model; independent
penetration-test sign-off remains owner-gated.

## Assets and principals

- **Operator/workspace**: local source tree, sessions, event logs, credentials,
  sandbox policy and trust record.
- **Daemon**: owns the Unix socket, session event log, kernel, plugin runtime,
  permission broker, remote TLS listener and web backend.
- **Surfaces**: TUI, Web/WASM, GUI, CLI, IDE clients, remote protocol clients,
  read-only share viewers and background/subagent workers.
- **Untrusted inputs**: model output, tool/kernel output, plugin manifests/docs
  JSON/HTML, MCP responses, pasted prompts, remote clients, webhooks and
  notification endpoints.

## Trust boundaries and data flows (ASCII)

```
[operator] --local Unix socket (SO_PEERCRED, 0600/0700)--> [replend]
   |                                                           |
   |  SSH tunnel (default remote)                              +--> [session event log]
   |  or explicit TLS + bearer/pair token                      +--> [kernel/sandbox executor]
   |                                                           +--> [permission broker + trust store]
   +--> [TUI/Web/GUI/CLI] <-- snapshot/SSE/actions --+         +--> [plugin runtime (Go plugins)]
                                                       +-------+--> [MCP servers]
[untrusted model/tool output] --> parser/schema/limits --> typed refusal/result, never trusted authority
[web share viewer] --GET /share/<token>--> redacted expiring read-only HTML/JSON (no actions)
[notification/webhook] <--SSRF-safe HTTPS + redacted payload/audit-- [notifier]
[background/subagent worker] --isolated worktree/context, sanitized env, process group--> results
```

## Boundaries and guarantees

- **Local transport**: Unix socket mode `0600` in `0700` run dir, peer UID
  checked; no TCP listener by default. Remote access defaults to SSH tunnel;
  explicit TLS requires config, tokens/pairing, scopes, rate limits and audit.
- **Authority**: protected actions (permission decisions, trust, secrets,
  sandbox, policy answers) are not plugin-interceptable; unknown methods fail
  closed; actions require same-origin/UI marker on Web; permission broker and
  kernel sandbox remain the boundary, not plugin UI.
- **Secrets**: credentials live in mode-0600 store/keyring/env broker; logs,
  audits, snapshots and share views redact secrets; notification/share archive
  paths redact by default and never log token values.
- **Isolation**: background workers use per-task git worktrees, sanitized env
  (credential-like names refused), task-local artifacts and process groups;
  subagents have narrowed permissions, isolated context, bounded summaries and
  budgets; workflows run in isolated work dirs with verification gates.
- **Supply chain**: workflows pin actions to SHAs, avoid
  `pull_request_target`/`continue-on-error`, secret scanning self-tests, denied
  unknown registries/git sources, signed release verification and SBOM/provenance
  scripts.
- **Persistence**: atomic writes, forward-only migrations, backup/restore drill,
  corrupt state refusal; canonical session logs are replayable and do not mutate
  on UI operations.

## Residual risks / owner-gated items

- Independent third-party penetration test and code security audit against built
  artifacts is not yet commissioned/performed.
- OS sandbox/kernel isolation depends on host support (user namespaces, landlock/
  seccomp); degraded hosts must be treated as lower assurance.
- External notification/webhook and public benchmark endpoints require operator
  allowlists and credentials; no live external run is claimed in pre-production.
- Threat model, supply-chain gate checks and internal artifact probes are
  maintained in-repo; severity/SLA risk acceptance and public advisory decisions
  require owner sign-off.
