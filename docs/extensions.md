# Extensions: Skills, REPL-Tools, Go plugins and REPL-MCP

Automata has four independent extension surfaces. Each has one job, one trust
model and one file format.

| Surface        | Purpose                                            | Format                        | In a cell                                   | Grants access                     |
| -------------- | -------------------------------------------------- | ----------------------------- | ------------------------------------------- | --------------------------------- |
| **Skills**     | Instructions, references, scripts and assets       | Agent Skills `SKILL.md`       | Catalog + activated body; resources by path | Never                             |
| **REPL-Tools** | Session-local typed Python functions               | `tool.toml` + Python package  | `automata.<namespace>.<tool>(...)`          | Declares needs; policy intersects |
| **Go plugins** | Out-of-process UI, control, hooks and plugin tools | `plugin.toml` + Go executable | Plugin host/UI surfaces                     | Plugin capabilities               |
| **REPL-MCP**   | External MCP servers                               | `repl-mcp.toml`               | `ai.mcp.<server>.<tool>(...)`               | MCP gate + policy                 |

Native capabilities under `ai.*` (`ai.fs`, `ai.search`, `ai.knowledge`,
`ai.lsp`) remain the core host surface and are not REPL-Tools. Go is never used
for REPL-Tools; REPL-Tools are Python only.

## Discovery layers

Workspace, parent-folder and global declarations follow one deterministic
precedence chain. For a workspace at `/work/team/project`, the layers are:

1. `/work/team/project/.automata` (workspace, highest precedence)
2. `/work/team/.automata` (nearest parent)
3. `/work/.automata` (farther parents up to the filesystem root)
4. `$XDG_CONFIG_HOME/automata` (global; falls back to `~/.config/automata`)
5. bundled assets in `extensions/repl-tools` and `plugins` (lowest precedence)

The global root is the existing user config directory, not `~/.automata`.
Within one layer the paths are:

| Surface         | Layer path                                      |
| --------------- | ----------------------------------------------- |
| REPL-Tools      | `<layer>/.automata/repl-tools/<name>/tool.toml` |
| Go plugins      | `<layer>/.automata/plugins/<name>/plugin.toml`  |
| REPL-MCP        | `<layer>/.automata/repl-mcp.toml`               |
| Skills (native) | `<layer>/.automata/skills/<name>/SKILL.md`      |

For the global layer the equivalent paths are
`$XDG_CONFIG_HOME/automata/repl-tools/<name>/tool.toml`,
`$XDG_CONFIG_HOME/automata/plugins/<name>/plugin.toml`,
`$XDG_CONFIG_HOME/automata/repl-mcp.toml` and
`$XDG_CONFIG_HOME/automata/skills/<name>/SKILL.md`.

A higher-precedence declaration wins for the same package, plugin or server
name, and the shadowed lower copy is recorded by the catalog and shown by
`automata extensions ... list` / `validate`. A malformed package, plugin file
or MCP file is isolated and reported; it does not hide a healthy lower layer.
MCP files merge per server name, so one layer can add a server while another
overrides a different one. Bundled REPL-Tools and plugins are ordinary entries
at the bottom of the chain and can be shadowed by user packages of the same
name.

## Skills: standard Agent Skills

A skill is a directory with a `SKILL.md` file and optional supporting files.
Nothing in the skill declares code, MCP servers or permissions.

```text
.agents/skills/git-review/       # cross-client convention
.automata/skills/git-review/     # Automata-native layered convention
  SKILL.md
  scripts/
  references/
  assets/
```

`SKILL.md` is YAML frontmatter plus Markdown. The specification fields are
`name` and `description` (required), and `license`, `compatibility`, `metadata`
and `allowed-tools` (optional). Unknown fields are tolerated and preserved so a
skill written for another harness remains usable. `allowed-tools` is advisory
and never becomes a permission grant.

Specification limits are enforced: name 1-64 characters, lowercase ASCII
letters/digits/hyphens with no leading/trailing or consecutive hyphens and
matching the directory; description 1-1024 characters; `compatibility` at most
500 characters. Long bodies are allowed. Existing compatibility quirks are
tolerated with a recorded warning: a display-label `name` that slugifies to the
directory keeps the directory slug as identity, an `allowed-tools` YAML list is
accepted as its space-joined spelling, and unquoted-colon frontmatter falls back
to a scalar-only reader.

Native `.automata/skills` roots follow the layered chain above. Cross-client
roots remain available at the workspace and user scopes: `.agents/skills`,
`.claude/skills`, `.opencode/skills` and their user equivalents. Grouped skill
directories are searched to depth 6; hidden directories, `node_modules` and
`target` are skipped.

Activation is explicit: the catalog lists name and description only, activating
a skill returns its body once and is idempotent, and deactivation removes it.
Resources are read without following symlinks outside the skill directory.

## REPL-Tools: Python only

A REPL-Tool package contains its manifest and its real Python source in the
same directory:

```text
.automata/repl-tools/git-review/
  tool.toml
  git_review.py
  helpers.py              # optional helper modules inside the package
```

```toml
[package]
name = "git-review"
namespace = "git_review"          # optional; derived from name if omitted
version = "0.1.0"
description = "Review commit ranges with typed helpers."
prompt = """
### automata.git_review
Namespace: automata.git_review
Available tools: review_range

Purpose:
  Review the commits between two refs and report findings.
"""
requirements = ["click==8.1.7"]   # pinned distribution==version only

# Optional: workspace paths generated by this package. The harness writes them
# into .automata/.gitignore, even while the package is disabled.
gitignore = [".automata/cache/git-review"]

[tools.review_range]
entry = "git_review:review_range" # module:attribute inside this package
description = "Review the commits between two refs."
# Optional argv prefixes that should call automata.git_review.review_range(...)
# instead of a shell program.
deny_bash = [["git", "log"], ["git", "show"]]

[permissions]
filesystem = ["read:.", "write:docs/**"]
network = false
subprocess = true
```

The manifest is declarative so the host can validate the package and its
permissions before executing the Python code. Rules enforced by
`automata-repl-tools`:

- unknown keys are refused; `name` is kebab-case and equals the directory;
- `namespace` must be a free Python identifier and is exposed as
  `automata.<namespace>`;
- at least one public Python-identifier tool is required;
- every `module:attribute` entry resolves to a `.py` file or package inside the
  package directory after symlink resolution;
- tool descriptions are one non-empty line;
- requirements are pinned `distribution==version`;
- filesystem grants are `read:<path>` or `write:<path>` relative to the
  workspace and may not contain parent traversal;
- `network` and `subprocess` default to `false` and are declarations of need,
  intersected with the session profile, never grants;
- `gitignore` lists concrete `.automata/<path>` entries copied into the
  generated `.automata/.gitignore`; every valid manifest contributes,
  including disabled and untrusted packages;
- `tools.<name>.deny_bash` lists argv prefixes. When that exact tool is active
  in the session, a matching command from a program terminal or process
  surface is refused before execution and names the exact Python call
  `automata.<namespace>.<name>(...)`. Rules from disabled or untrusted tools
  are inactive.

The session exposes the package as `automata.<namespace>.<tool>`. Each call runs
in a worker process in the package's declared audit scope, with JSON arguments
and result capped by the kernel frame limits. The optional `prompt` field is
the package's hand-written module guide: it is injected into the compiled
system prompt's `--- repl ---` section for the session and exposed as
`automata.<namespace>.__prompt__`. When it is omitted, the one-line
`description` is used as the fallback. Bundled packages in this tree:

- `todo` — session-scoped evidence-gated todolist;
- `workspace` — workspace marker/vault init, project registry validation and
  project add/update/remove/attribution;
- `git` — safe local Git reads and writes, including managed worktrees under
  `.automata/worktrees`.

## Go plugins

A Go plugin is a standalone executable described by `plugin.toml`; it is not a
REPL-Tool and does not appear under `automata.*`; `tools` is not bound in cells.

```text
.automata/plugins/my-plugin/
  plugin.toml
  my-plugin                 # built executable named by entry
```

```toml
name = "my-plugin"
version = "0.1.0"
description = "Adds a pane and an observer hook."
entry = "my-plugin"          # relative to this directory, or absolute
capabilities = ["ui:pane", "hook:observe"]
digest = "hex-blake3"        # optional pinned executable digest
```

Go source normally lives in the author's repository (for bundled plugins:
`plugins/<name>/` with `main.go` and `go.mod`); the runtime layer holds the
manifest and built executable. `entry` is resolved before the plugin is
spawned, the optional digest is verified, and capabilities are checked during
the `plugin.register` handshake. A crashed or malformed plugin is isolated
behind the plugin host boundary.

Bundled plugins are `automata-ui` (styles, themes, panes, plugin tools and
controls), `todo` (session todolist panel) and `goal` (the `/goal` command and
the session goal sidebar panel). The plugin host keeps timeouts,
capability checks, restart and observer-hook delivery; plugin tools stay on the
plugin protocol and are never bound as Python REPL-Tools.

## REPL-MCP: MCP servers for a session

MCP declarations live in `repl-mcp.toml` files at the layers above:

```text
.automata/repl-mcp.toml
$XDG_CONFIG_HOME/automata/repl-mcp.toml
```

```toml
[servers.notes]
transport = "stdio"
command = "notes-mcp"
args = ["--vault", "notes"]
env = ["HOME"]                    # names only, never values
tools = ["search", "read_note"]   # optional allowlist

[servers.docs]
transport = "http"
url = "https://docs.example/mcp"
credential = "mcp.docs"           # broker key, never a token
```

Rules enforced by `automata-repl-mcp`:

- server names are kebab-case; unknown keys are refused;
- `stdio` requires `command`, allows `args` and `env`, and refuses `url` and
  `credential`;
- `http` requires `url`, allows `credential` and refuses `command`, `args` and
  `env`;
- `env` lists variable names only: `*`, values containing `=`, NUL and invalid
  names are refused, and duplicates are refused;
- `credential` is a lowercase dotted broker key (at least two segments), never a
  token; a credential over cleartext `http` is refused;
- URLs refuse userinfo and credential-looking query parameters;
- tool allowlists contain non-empty, unique, whitespace-free names.

Workspace/parent/global files merge per server name with nearest-layer wins and
the shadowed declaration recorded. A malformed higher file does not hide a
healthy lower file. Exposed tools remain `configured ∩ listed ∩ profile` once
the runtime mounts the server; the client speaks MCP protocol `2025-06-18`.
Runtime exposure is `ai.mcp.<server>.<tool>`.

## CLI

```sh
automata extensions skills  list|show <name>|validate [--root <dir>]
automata extensions tools   list|show <name>|validate [--root <dir>]
automata extensions plugins list|show <name>|validate [--root <dir>]
automata extensions mcp     list|show <name>|validate [--root <dir>]
automata extensions migrate <legacy-skill-dir> [--root <dir>]
```

Listings print the source layer, and shadowed/refused entries are reported
separately. Exit codes: `0` all read declarations parsed, `1` a declaration was
refused or `show` named nothing, `2` usage error.

`migrate` is one-way. It reads a legacy `SKILL.toml` once and writes
`.agents/skills/<name>/SKILL.md`, `.automata/repl-tools/<name>/` when Python
tools exist, and `[servers.<name>]` in `.automata/repl-mcp.toml`. The split
runtime never reads `SKILL.toml`.

## Trust boundary

- Skills are instructions: they carry no permissions. Project skills are
  untrusted prompt input until the workspace is trusted.
- REPL-Tools are Python code: trust precedes execution; requirements install
  only into a session overlay; declared filesystem/network/subprocess needs are
  checked by the runtime audit scope and session profile.
- Go plugins are executables: trust precedes spawning; capabilities gate what
  the host accepts from the registration; the plugin host supplies timeout and
  crash isolation.
- REPL-MCP servers are processes or network endpoints: trust and approval are
  required before starting a project/ancestor/global-declared server, and every
  call passes the MCP gate and policy.

## Legacy compatibility

`automata skills` and `crates/automata-skills` still implement the old
`SKILL.toml` format as a compatibility bridge for the existing daemon, kernel
overlay and tests. It is legacy, not the contract for new extensions. New work
uses the four crates below:

- `crates/automata-agent-skills`
- `crates/automata-repl-tools`
- `crates/automata-plugins`
- `crates/automata-repl-mcp`

See [install.md](install.md) for machine installation, bundled assets and
authoring/installing user extensions at each layer.

## Terminal binding, REPL-Tool reload and environment profiles

REPL-Tools are session-local typed Python functions loaded from `tool.toml` plus
a Python package and exposed under the pre-bound `automata.<namespace>.<tool>(...)`
surface with implicit caller identity and permission filtering. The retired
`tools.<namespace>` namespace is not bound in cells. REPL-Tool reload is generationed and atomic: the daemon stages
immutable manifest/content/signature/prompt/stub snapshots, rejects invalid stages
while keeping the old generation callable, swaps on commit without restarting
existing Python terminals, and journals tool generation/hash metadata. Go plugin
reload stages build/health checks, keeps the old instance on failure and drains old
calls; environment profile changes in `.automata/environments.toml` apply to new
terminals only and never mutate a live terminal environment.
