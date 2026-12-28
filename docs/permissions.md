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

## Allowed roots

A filesystem action is confined to a closed set of roots:

| Root                                                                 | Access         |
| -------------------------------------------------------------------- | -------------- |
| Workspace folder                                                     | read and write |
| Per-session temp folder (`<state_dir>/sessions/<id>/tmp`)            | read and write |
| Harness-owned assets: installed REPL-Tools, plugins, skills, runtime | read-only      |
| Global user preferences (`~/.automata`, `$XDG_CONFIG_HOME/automata`) | read-only      |

The session temp folder is created when the session starts and is exposed to
the kernel, tools and terminals as `AUTOMATA_SESSION_TMP`. Symlinks are resolved
before the check, so a link inside the workspace cannot point outside a root.
A write to a read-only root is refused with `permission.denied`; a path outside
every root is refused with `path.outside_workspace`, and the error names the
path and the allowed roots.

## Rule decisions and composition

Each rule is `allow` or `deny`. `deny` wins over `allow` on equal specificity.
Inside one scope the most specific rule wins. Across scopes the broker meets
each scope's answer: a narrower layer can only make the decision more
restrictive, never lift a wider `deny`. A silent scope contributes no opinion,
and the action class's default applies only when no scope had one.

The built-in defaults carry no permission rule. The `mode` key in a layer
becomes one `any` rule per action (global and workspace) or one prefix rule per
filesystem action (child layers).

`ask` is not a decision. A `permissions.ask` entry or `mode = "ask"` is a typed
configuration refusal; the store never prompts the operator, and there is no
permission answer or grant.

## Layers and scopes

Configuration is read in widening-to-narrowing order:

| Layer     | Where                                                        | Scope             |
| --------- | ------------------------------------------------------------ | ----------------- |
| global    | `~/.automata/permissions.toml` (`AUTOMATA_HOME` overrides)   | `global`          |
| ancestors | every existing ancestor `<dir>/.automata/permissions.toml`   | `global`/ancestor |
| workspace | `<workspace>/.automata/permissions.toml`                     | `workspace`       |
| project   | `<workspace>/.automata/projects/<name>/permissions.toml`     | `project`         |
| session   | `--set permissions.…`                                        | `session`         |
| role      | the agent role profile                                       | `role`            |
| managed   | OS managed directory `permissions.toml` (read-only, highest) | `global` (meet)   |

Every layer that writes a `[permissions]` table becomes its own policy. The
broker meets policies; it does not replace a lower layer's list with the
effective configuration value. This is why `workspace mode = "allow"` cannot
lift a global `deny`, and `workspace deny = []` cannot erase a global deny.

The managed layer is fixed by the OS (`/etc/automata/managed/`,
`/Library/Application Support/Automata/managed` or
`%ProgramData%\Automata\managed`), must be a real non-writable directory and
file set owned by the administrator, and is applied above session flags as
well as user and project layers. Its `permissions.toml` is its own policy in
the meet, so no user, workspace, project or session rule can widen a managed
deny; only the managed layer itself may write `[managed]`. See
`docs/configuration.md` and `docs/runbooks/managed-enterprise-policy.md`.

## Child directory layers

Any non-internal child directory under the workspace may carry
`<dir>/.automata/permissions.toml`. Child layers are permissions-only: the file
may carry `[permissions]` (and `version`), and nothing else. A child entry may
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

Because child files are monotonic (they can only deny more), a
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
questions from its workspace policies; there is no prompt and no permission
grant. A refusal is deterministic and spends nothing. The same policy checks
cover daemon first-prompt topic generation (under a one-turn preflight
reservation released on every outcome; refusal falls back to the deterministic
prompt topic) and `automata models discover`/`probe` (`net.http` before
metadata requests, `model.call` plus `net.http` before a billable probe,
configured permission policies only). The agent loop reserves weighted tokens
before the gate and releases the reservation when the gate refuses, so a denied
call spends nothing (`budget` refusals are `budget.exhausted` /
`stop.budget`). Decisions are audited as `spend.checked` with only action,
resource, decision and code; prompts and credentials never appear. The
scripted mock provider is not live and bypasses the spend gate.

## Terminal permissions, observer access and redaction

Chat Session is the security principal: owner identity is derived from the
authenticated caller and never accepted as an argument. Every terminal records
`chat_session_id`/owner; same-workspace other Chat Sessions are read-only
observers and cross-workspace callers are refused. Owners may create/start/run/
notify/interrupt/terminate/update; observers may read/wait/list/status and receive
redacted read-only snapshots/events, and mutation attempts return typed
`terminal.read_only` or `permission.denied` outcomes recorded in the journal.

Python terminals have a minimal runtime with no shell binaries, no workspace
mount, no external network route and no process creation (`fork`, `vfork`, process
`clone`, `execve`, `execveat` denied by seccomp, with AST/audit checks giving
clear `automata.policy.shell_forbidden` errors). Program terminals are opt-in
`kind = program` terminals started with explicit direct argv only; shell
interpreters/scripts are refused, stdin is not interactive and processes run in
their own cgroup. Child tools may internally invoke a shell; the harness never
constructs or offers a shell command.

Capability calls use the pre-bound `automata` package and canonical
`automata.<module>.<tool>(...)`; `tools.*` is retired and returns
`tool.removed`. Permission layers compose by intersection and manifest needs are
never grants. Permissions, trust checks and sandbox policy are evaluated against
the current daemon generation even inside an older run, so a tightening applies
to the next call immediately. Extension packages declare filesystem/network/
subprocess needs and run under the intersected policy and least-privilege roots.

Secrets and token-shaped values are redacted before model-visible output, journal
records, snapshots, notifications, errors and artifacts; program argv/env/output
and fs path errors are redacted too. Live replay never resolves secret values
implicitly (`authorize_secrets` is explicit opt-in). Read-only observer UI hides
mutation controls, and server-side refusal remains the boundary even if a client
renders a hostile or stale control.
