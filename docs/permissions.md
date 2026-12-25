# Permissions

The permission broker decides what an agent may do. Configuration is data; the
closed action vocabulary, the scopes and the broker's resolution rules are the
contract. The code and its tests are the authority when this page and the code
disagree.

## Action vocabulary

The closed action set is `automata-permissions::Action`. Filesystem actions
are `fs.read`, `fs.list`, `fs.write`, `fs.edit`, `fs.delete` and
`fs.move`. Other actions cover processes, network, git, MCP, skills, knowledge,
research, vault, plan, agents, budget, secrets, kernel, gates, models, addons
and tasks; a rule action outside that set is a typed refusal, never a rule that
matches nothing.

A rule entry is `<action>:<pattern>`. A path pattern is a relative, normalized
glob (`**`, `*`, exact paths); `..`, an absolute path and a NUL are refused.

## Rule decisions and composition

Each rule is `allow`, `ask` or `deny`. `deny` wins over `ask`, which wins
over `allow`, on equal specificity. Inside one scope the most specific rule
wins; two incomparable rules meet at the more restrictive decision. Across
scopes the broker meets each scope's answer: a narrower layer can only make the
decision more restrictive, never lift a wider `deny` or `ask`. A silent scope
contributes no opinion, and the action class's default applies only when no
scope had one.

The built-in defaults carry no permission rule. The `mode` key in a layer
becomes one `any` rule per action (global and workspace) or one prefix rule per
filesystem action (child layers).

## Layers and scopes

Configuration is read in widening-to-narrowing order:

| Layer     | Where                                                                                   | Scope           |
| --------- | --------------------------------------------------------------------------------------- | --------------- |
| global    | `$XDG_CONFIG_HOME/automata/permissions.toml` (or `~/.config/automata/permissions.toml`) | `global`        |
| workspace | `<workspace>/.automata/permissions.toml`                                                | `workspace`     |
| project   | `<workspace>/.automata/projects/<name>/permissions.toml`                                | `project`       |
| session   | `--set permissions.…`                                                                   | `session`       |
| role      | the agent role profile                                                                  | `role`          |
| managed   | OS managed directory `permissions.toml` (read-only, highest)                            | `global` (meet) |

Every layer that writes a `[permissions]` table becomes its own policy. The
broker meets policies; it does not replace a lower layer's list with the
effective configuration value. This is why `workspace mode = "allow"` cannot
lift a global `deny`, and `workspace deny = []` cannot erase a global deny.

The managed layer is fixed by the OS, validated as a real root-owned non-writable
location in production, and applied above session flags. Its permissions table
is its own meet layer, so lower layers cannot widen a managed deny; the
`[managed]` config table is refused in every non-managed layer. See
`docs/configuration.md` (umbrella) and
`docs/runbooks/managed-enterprise-policy.md`.

## Child directory layers

Any non-internal child directory under the workspace may carry
`<dir>/.automata/permissions.toml`. Child layers are permissions-only: the file
may carry `[permissions]` (and a `version` or canonical `schema_version` header), and nothing else. A child entry may
only name a filesystem action; `net.http`, `proc.exec` and the rest are refused
there.

Child rules are relative to the child directory and apply only to that
directory and its descendants:

- `fs.write:**` in `pkg/.automata/permissions.toml` governs `pkg` and
  everything under it (as a prefix rule).
- `fs.write:src/**` becomes `pkg/src/**`.
- `fs.write:*` becomes `pkg/*`.
- a child `mode` rule applies to the six filesystem actions only, scoped to the
  child subtree.

Parent rules propagate down: global and workspace rules apply to the child
paths too. A child rule can only narrow a parent decision because the broker
meets the child (`child` scope) with the wider scopes. A sibling subtree is
never affected by a child layer. The walk skips symlinks and the `.git`,
`.automata`, `target` and `node_modules` directories, so build and internal
trees cannot inject rules. A malformed child file is a typed config refusal
naming the file, line and key.

Because child files are monotonic (they can only deny or ask more), a
repository-controlled child file cannot widen the operator's global or
workspace policy. The sandbox and the broker remain the containment boundary;
the configuration layers are policy, not containment.

## Explanations

`permissions.explain` answers from the daemon's broker over every layer's
typed table. It reports the decision, the winning rule (including a child
layer's note naming its file), the scope and the authority or refusal when one
applies. `config.explain` explains the merged configuration value, while the
broker consumes each layer's own table; the two answer different questions and
neither is a second resolver.

## Live model spend gate

Every live provider call asks `model.call` for the model id and `net.http` for
the query-free endpoint (`scheme://host:port/path`) before the adapter builds a
request. The headless run defaults to deny for the `spend` and `network` classes;
operators grant explicitly with `--allow model.call:* --allow
net.http:https://host:443/path` (or policy rules). The daemon resolves the same
questions from its workspace policies and can route `ask` decisions to the
permission hub; with no client an `ask` settles to `permission.ask_timeout`.
The same policy checks cover daemon first-prompt topic generation (under a
one-turn preflight reservation released on every outcome; refusal falls back to
the deterministic prompt topic) and `automata models discover`/`probe`
(`net.http` before metadata requests, `model.call` plus `net.http` before a
billable probe, configured permission policies only, non-interactive `ask`
refuses). The agent loop reserves weighted tokens before the gate and releases
the reservation when the gate refuses, so a denied call spends nothing
(`budget` refusals are `budget.exhausted` / `stop.budget`). Decisions are
audited as `permission.asked` / `permission.answered` (daemon also emits
`spend.checked`) with only action, resource, decision and code; prompts and
credentials never appear. The scripted mock provider is not live and bypasses
the spend gate.

## Terminal permissions, observer access and redaction

Chat Session is the security principal: owner identity is derived from the
authenticated caller. Same-workspace other Chat Sessions are read-only observers;
cross-workspace callers are refused. Observers may read/wait/list/status and receive
redacted read-only snapshots/events; mutations return typed `terminal.read_only` or
`permission.denied` outcomes in the journal.

Python terminals cannot create processes, see shell binaries, mount the workspace
or open external network routes; seccomp is authoritative with AST/audit checks
giving actionable `automata.policy.shell_forbidden` errors. Program terminals use
explicit direct argv only, refuse shell interpreters/scripts, have no interactive
stdin and run in their own cgroup; child tools may internally use a shell but the
harness never constructs one. Capability calls use the pre-bound `automata`
package and canonical `automata.<module>.<tool>(...)`; `tools.*` is retired and returns
`tool.removed`. Permissions, trust checks and sandbox policy are evaluated
against the current generation even inside an older run, so tightening applies to
the next call immediately. Secrets and token-shaped values are redacted in output,
arguments, env, errors, snapshots, journal, notifications and artifacts; live
replay never resolves secret values implicitly.
