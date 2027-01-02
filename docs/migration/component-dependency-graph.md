# Component dependency graph

Generated from frozen snapshot manifests.

## Internal crate edges

- `replen-addons` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-agent` (replen-base): `replen-budget`, `replen-context`, `replen-core`, `replen-errors`, `replen-provider`, `replen-secrets`
- `replen-agent-skills` (replen-base): `replen-core`, `replen-testkit`
- `replen-app` (replen-base): `replen-core`, `replen-proto`, `replen-testkit`
- `replen-bench` (replen): `replen-budget`, `replen-core`, `replen-events`, `replen-store`, `replen-telemetry`, `replen-testkit`
- `replen-bridge` (replen-base): `replen-core`, `replen-embed`, `replen-errors`, `replen-graph`, `replen-kernel`, `replen-knowledge`, `replen-labels`, `replen-research`, `replen-testkit`
- `replen-budget` (replen-base): `replen-core`, `replen-errors`
- `replen-canvas` (replen-base): `replen-core`, `replen-graph`
- `replen-cli` (replen-daemon): `replen-addons`, `replen-agent`, `replen-agent-skills`, `replen-bridge`, `replen-budget`, `replen-canvas`, `replen-client`, `replen-config`, `replen-core`, `replen-coverage`, `replen-errors`, `replen-evals`, `replen-events`, `replen-events`, `replen-graph`, `replen-index`, `replen-kernel`, `replen-knowledge`, `replen-labels`, `replen-lsp`, `replen-mcp`, `replen-net`, `replen-permissions`, `replen-plan`, `replen-plugins`, `replen-provider`, `replen-repl-mcp`, `replen-repl-tools`, `replen-routing`, `replen-sandbox`, `replen-secrets`, `replen-session`, `replen-skills`, `replen-store`, `replen-store`, `replen-telemetry`, `replen-testkit`, `replen-tools`, `replen-ui`, `replen-vault`, `replen-vault-tools`, `replen-workflow-host`, `replen-workspace`
- `replen-client` (replen-base): `replen-config`, `replen-core`, `replen-proto`, `replen-testkit`
- `replen-config` (replen-base): `replen-core`, `replen-errors`, `replen-permissions`, `replen-testkit`
- `replen-context` (replen-base): `replen-core`, `replen-errors`, `replen-provider`
- `replen-coord` (replen): `replen-core`, `replen-errors`, `replen-graph`, `replen-plan`, `replen-scheduler`, `replen-testkit`
- `replen-coverage` (replen-base): `replen-core`, `replen-errors`, `replen-graph`, `replen-plan`, `replen-testkit`, `replen-vault`
- `replen-daemon` (replen-daemon): `replen-agent`, `replen-app`, `replen-bridge`, `replen-budget`, `replen-cli`, `replen-config`, `replen-context`, `replen-core`, `replen-errors`, `replen-events`, `replen-events`, `replen-graph`, `replen-kernel`, `replen-knowledge`, `replen-lsp`, `replen-mcp`, `replen-net`, `replen-orchestrator`, `replen-permissions`, `replen-plan`, `replen-proto`, `replen-provider`, `replen-questions`, `replen-repl-mcp`, `replen-repl-tools`, `replen-roles`, `replen-sandbox`, `replen-secrets`, `replen-skills`, `replen-store`, `replen-testkit`, `replen-tools`, `replen-vault`, `replen-vault-tools`, `replen-web`, `replen-workflow-host`
- `replen-decide` (replen-base): `replen-core`, `replen-errors`, `replen-policy`
- `replen-delegates` (replen-base): `replen-core`, `replen-errors`, `replen-kernel`, `replen-permissions`, `replen-roles`, `replen-testkit`
- `replen-docs` (replen-base): `replen-graph`, `replen-net`, `replen-scip`, `replen-testkit`
- `replen-embed` (replen-base): `replen-core`, `replen-errors`
- `replen-errors` (replen-base): `replen-core`, `replen-testkit`
- `replen-evals` (replen-base): `replen-agent`, `replen-budget`, `replen-core`, `replen-errors`, `replen-provider`, `replen-testkit`
- `replen-events` (replen-base): `replen-core`
- `replen-extract` (replen-base): `replen-core`, `replen-errors`, `replen-graph`, `replen-scip`, `replen-testkit`
- `replen-git` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-graph` (replen-base): `replen-core`, `replen-errors`, `replen-plan`, `replen-testkit`
- `replen-gui` (replen-gui): `replen-ui`, `replen-web`
- `replen-index` (replen-base): `replen-core`, `replen-errors`, `replen-extract`, `replen-graph`, `replen-testkit`, `replen-workspace`
- `replen-instructions` (replen-base): `replen-core`, `replen-errors`
- `replen-kernel` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-knowledge` (replen-base): `replen-bridge`, `replen-core`, `replen-errors`, `replen-extract`, `replen-graph`, `replen-kernel`, `replen-labels`, `replen-permissions`, `replen-testkit`, `replen-vault`
- `replen-labels` (replen-base): `replen-core`, `replen-embed`, `replen-errors`, `replen-graph`
- `replen-lsp` (replen-base): `replen-bridge`, `replen-config`, `replen-core`, `replen-errors`, `replen-kernel`, `replen-testkit`
- `replen-mcp` (replen-base): `replen-core`, `replen-errors`, `replen-net`, `replen-permissions`, `replen-sandbox`, `replen-secrets`, `replen-testkit`
- `replen-merge` (replen-base): `replen-core`, `replen-errors`, `replen-git`, `replen-testkit`
- `replen-net` (replen-base): `replen-core`, `replen-errors`, `replen-permissions`, `replen-secrets`, `replen-testkit`
- `replen-orchestrator` (replen-base): `replen-core`, `replen-decide`, `replen-errors`, `replen-plan`
- `replen-permissions` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-plan` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-plugins` (replen-base): `replen-core`, `replen-testkit`
- `replen-policy` (replen-base): `replen-core`
- `replen-proto` (replen-base): `replen-core`, `replen-errors`
- `replen-provider` (replen-base): `replen-core`, `replen-errors`, `replen-net`, `replen-testkit`
- `replen-questions` (replen-base): `replen-core`, `replen-errors`, `replen-roles`, `replen-testkit`
- `replen-repl-mcp` (replen-base): `replen-core`, `replen-testkit`
- `replen-repl-tools` (replen-base): `replen-core`, `replen-testkit`
- `replen-research` (replen-base): `replen-bridge`, `replen-core`, `replen-kernel`, `replen-net`, `replen-permissions`, `replen-testkit`
- `replen-resolve` (replen-base): `replen-core`, `replen-errors`, `replen-graph`
- `replen-roles` (replen-base): `replen-core`, `replen-errors`
- `replen-routing` (replen-base): `replen-budget`, `replen-config`, `replen-core`, `replen-errors`, `replen-provider`
- `replen-sandbox` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-sandbox-exec` (replen-base): `replen-sandbox`, `replen-testkit`
- `replen-scheduler` (replen-base): `replen-budget`, `replen-core`, `replen-graph`, `replen-plan`
- `replen-scip` (replen-base): `replen-core`, `replen-errors`, `replen-extract`, `replen-graph`, `replen-testkit`
- `replen-secrets` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-session` (replen-base): `replen-core`, `replen-events`, `replen-store`
- `replen-shell` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`
- `replen-skills` (replen-base): `replen-core`, `replen-errors`, `replen-events`, `replen-testkit`
- `replen-store` (replen-base): `replen-core`, `replen-errors`, `replen-events`, `replen-testkit`
- `replen-telemetry` (replen-base): `replen-core`, `replen-events`
- `replen-testkit` (replen-base): `replen-config`, `replen-core`
- `replen-tools` (replen-base): `replen-bridge`, `replen-core`, `replen-errors`, `replen-extract`, `replen-kernel`, `replen-lsp`, `replen-mcp`, `replen-net`, `replen-permissions`, `replen-secrets`, `replen-shell`, `replen-testkit`, `replen-workspace`
- `replen-tui` (replen-tui): `replen-ui`, `replen-web`
- `replen-tui-mcp` (replen-tui): `replen-mcp`
- `replen-ui-web` (replen-daemon): `replen-ui`
- `replen-vault` (replen-base): `replen-core`, `replen-errors`, `replen-graph`, `replen-labels`, `replen-permissions`, `replen-testkit`
- `replen-vault-tools` (replen-base): `replen-bridge`, `replen-kernel`, `replen-permissions`, `replen-testkit`, `replen-vault`
- `replen-wasm` (replen-base): `replen-addons`, `replen-core`, `replen-errors`, `replen-testkit`
- `replen-web` (replen-daemon): `replen-core`, `replen-plugins`, `replen-proto`, `replen-provider`, `replen-secrets`, `replen-testkit`, `replen-ui`
- `replen-workflow-host` (replen-base): `replen-agent`, `replen-budget`, `replen-config`, `replen-core`, `replen-kernel`, `replen-orchestrator`, `replen-plan`, `replen-proto`, `replen-provider`, `replen-questions`, `replen-roles`, `replen-testkit`
- `replen-workspace` (replen-base): `replen-core`, `replen-errors`, `replen-testkit`

## Repo-level edges

- `replen` -> `replen-base`
- `replen-daemon` -> `replen-base`
- `replen-gui` -> `replen-base`, `replen-daemon`
- `replen-tui` -> `replen-base`, `replen-daemon`

Base has no cross-component dependency edges.
