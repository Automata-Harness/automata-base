# Security claims

A claim in this page that the code cannot support is a bug in this page; the
code and its tests are the contract.

## Extension trust

Session kernels inherit only the allowlisted user-shell environment names in
`USER_SHELL_ENV` (see `docs/tui.md`); no credential variables are copied. User
tool/config paths are granted read or read-execute only when they lie outside
the workspace and outside sensitive home subtrees, and nothing grants write
under `$HOME`.

File permissions are layered global, workspace, project and child-directory
policies over the broker's meet semantics: a child `<dir>/.automata/permissions.toml`
can only narrow the parent policy and only names filesystem actions, so it cannot
widen access. Details are in `docs/permissions.md`.

Extensions follow the layered discovery chain described in `docs/extensions.md`.
Skills are instructions only and never grant access. Python REPL-Tools declare
filesystem/network/subprocess needs that the runtime audit scope and session
profile intersect, and their declarations are validated before import. Go
plugins are out-of-process executables gated by manifest capabilities, optional
digest verification and the plugin host timeout/restart boundary. REPL-MCP
servers are processes or HTTP endpoints gated by the MCP permission gate and
broker; credentials stay broker keys, never tokens. Project, parent and global
extensions are untrusted until reviewed through the trust flow; Landlock, the
permission broker and the sandbox remain the containment boundary.

## Managed enterprise policy

An organization-managed layer in the OS-fixed directory above user, workspace,
project and session configuration enforces provider/model/tool/MCP/plugin and
interceptor allowlists, disables auto-answer bypass and source-plugin auto-build,
can force the sandbox launcher and kernel audit logging, and adds meet-only
permission rules. The directory and files must be real, non-writable by
non-admins and root-owned in the production location; malformed or tampered
policy fails resolution closed. Lower layers cannot write the `[managed]` table
and cannot widen a managed permission deny. See
`docs/runbooks/managed-enterprise-policy.md`.

## Terminal security model

Terminal security is layered and fail-closed: runtime image and seccomp deny
process creation, shell executables, external network and workspace mounts;
Landlock/cgroup and a private scratch directory confine resources; AST/audit checks
give typed refusals; unregistered RPC methods and cross-chat mutations are refused.
Program terminals use direct argv only under group supervision with no interactive
stdin. The daemon owns registry, append-only journal and replay authority: intent
before execution and outcome after, crash recovery marks in-flight actions
interrupted/unknown without auto-running, exact review never executes tools,
fork replay uses new ids and fixed responses, and live re-execution reports
divergence rather than claiming bit-exact heap replay. Secrets are redacted
throughout; notifications are bounded one-shot/coalesced safe-boundary events with
status/cursor only; observer projections are read-only. UI rendering strips ANSI/
control text, HTML/scripts, images and hostile links and caps payloads; rendered
terminal/UI events never enter model context. Hot reload stages/validates
generations before atomic commit, keeps last-known-good diagnostics, drains old
transports/plugin calls, re-evaluates permissions/trust/sandbox against the current
generation and never stores credentials in events or journals.
