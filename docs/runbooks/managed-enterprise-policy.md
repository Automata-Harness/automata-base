# Managed enterprise policy runbook

This runbook deploys organization-managed Replen policy above every user,
workspace, project and session layer. The managed layer is read last and its
values win over lower layers; permissions remain meet-only so no lower layer
can widen a managed deny.

## Managed source locations

The path is fixed by the operating system and cannot be redirected by an
environment variable, repository file or CLI flag.

| OS      | Directory                                     |
| ------- | --------------------------------------------- |
| Linux   | `/etc/replen/managed`                         |
| macOS   | `/Library/Application Support/Replen/managed` |
| Windows | `%ProgramData%\Replen\managed`                |

A working copy may use `Layers::with_managed` in an embedding; the command
line and daemon always read the OS location. A missing production directory
means no managed policy. A missing explicitly configured directory is an
error.

Files in the managed directory are `config.toml` and `permissions.toml`.
The directory and files must be regular (not symlinks), not group/other
writable, and in the production location owned by root on Unix. Recommended
modes: directory `0555`, files `0444` owned by root:root. Delivery
packages should be signed by the organization's endpoint-management pipeline;
Replen rejects tampered permissions and malformed TOML before starting a run.

## Example managed policy

```toml
# config.toml
[managed]
allowed_providers = ["azure-gateway", "approved-local"]
allowed_models = ["gpt-4.1", "gpt-4.1-mini"]
allowed_tools = ["repl", "search"]
allowed_plugins = ["replen-ui", "replen-goal", "replen-todo"]
allowed_mcp_servers = ["notes"]
blocked_interceptors = ["prompt_augmentation", "plugin_command_routing"]
allow_bypass = false
allow_auto_build = false
require_sandbox = true
require_audit = true
allow_telemetry = false

[providers]
network = "off"

[network]
allow = []

[browser]
net_allow = []

[extensions.plugins.replen-goal]
enabled = false
```

```toml
# permissions.toml
[permissions]
deny = [
  "proc.exec:*",
  "net.http:*",
  "model.call:*",
  "plugin.call:*",
  "mcp.call:*",
]
```

An absent allowlist is open; a present list allows only its entries and a star
entry allows all names. Empty lists deny every name in that category. The
`[managed]` table is accepted only from the managed layer: writing it from a
workspace, project, user or session layer is a typed refusal, and session
`--set` flags cannot override managed values.

Permission rules are meet-only. A managed deny cannot be lifted by a workspace
allow, and a managed permissions table is its own policy scope (reported as
global in explanations). Narrower allow rules inside the same managed policy
still win by broker specificity; write broad denies for classes that must
never run.

## Effects enforced by hosts

- Providers and models: headless `replen run`, daemon provider admission and
  session model switching, and `replen models discover/probe` refuse names
  outside `allowed_providers` / `allowed_models` before a request is built.
- Tools/MCP/plugins: configured tool backends and extension tools are pruned;
  plugin loading and MCP server mounting skip names outside their allowlists.
- Interceptors: managed `blocked_interceptors` entries match interceptor id
  or point (or `*`) and are omitted from registration and invocation.
- Modes: `allow_bypass = false` refuses daemon `--answer` operator
  auto-answer; `allow_auto_build = false` forces source plugins to a
  prebuilt executable (never automatic build); `require_sandbox` refuses
  `REPLEN_SANDBOX_EXEC` launcher overrides; `require_audit` refuses
  `REPLEN_GUARDRAILS=off`; `allow_telemetry` is reserved for opt-in
  telemetry hosts.
- Network/sandbox: managed `[providers] network = "off"`, empty `[network]
allow` / `[browser] net_allow` and permission denies are effective values
  seen by every host.

## Verification and diagnostics

1. Validate files: `replen config check --root <workspace>` resolves the managed
   layer and fails closed naming the file, line and key on any error.
2. Explain a value: `replen config explain git.history` prints the winning
   source as `[managed policy <path>]` and lists overridden lower-layer values.
3. Explain a decision: `replen permissions explain fs.write secrets/key` lists
   the managed policy layer and winning rule.
4. Refusals: headless runs exit 2 with the managed source path and allowed list;
   daemon prompts return `permission.denied` or `provider.not_admitted` in
   the protocol vocabulary; daemon start returns a managed policy error for
   refused bypass/sandbox/audit modes.
5. Audit: headless event logs carry `spend.checked`
   and `error.recorded`; daemon runs emit `spend.checked` and
   `error.recorded`; plugin runtime retains bounded audit records for load and
   interceptor decisions.

## Rollback

The managed layer is an ordinary read-only directory; remove or replace it
with the validated previous generation and restart `replend`. Do not make the
directory writable by non-admins as a workaround. A malformed or unreadable
policy refuses resolution, so rollback is the recovery path.
