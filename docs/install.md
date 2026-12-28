# Install and extension setup

This page covers installing Automata into a prefix and adding Python
REPL-Tools, Go plugins and MCP servers at workspace, parent-folder or global
scope. For the extension contract itself see [extensions.md](extensions.md).

## Prerequisites

Linux with landlock, Rust 1.100 or newer, a Python 3.14 `python3` on PATH, and
`uv` for the pinned `dill` dependency. Go is optional: when present,
`install.sh` also builds and installs the bundled Go plugins.

## Install into a prefix

```sh
./install.sh --dry-run          # print every write; change nothing
./install.sh                    # build and install into ~/.local
./install.sh --verify           # re-hash installed files
./install.sh --uninstall        # verify, then remove installed files
```

Use `--prefix <dir>` to choose another absolute prefix (default
`$AUTOMATA_PREFIX`, else `~/.local`). The install writes only under the prefix
and cargo's build directory; it never writes a project's `.automata/` or edits
a shell profile.

Typical prefix layout:

```text
<prefix>/bin/automata
<prefix>/bin/automatad
<prefix>/bin/automata-tui
<prefix>/bin/automata-gui
<prefix>/bin/automata-coord
<prefix>/bin/automata-sandbox-exec
<prefix>/lib/automata/python/automata_runtime/**
<prefix>/lib/automata/repl-tools/todo/tool.toml
<prefix>/lib/automata/repl-tools/workspace/tool.toml
<prefix>/lib/automata/repl-tools/git/tool.toml
<prefix>/lib/automata/plugins/automata-ui/plugin.toml
<prefix>/lib/automata/plugins/automata-ui/automata-plugin-ui-panels
<prefix>/lib/automata/plugins/automata-todo/plugin.toml
<prefix>/lib/automata/plugins/automata-todo/automata-plugin-todo
<prefix>/lib/automata/plugins/automata-goal/plugin.toml
<prefix>/lib/automata/plugins/automata-goal/automata-plugin-goal
<prefix>/lib/automata/install.sha256
```

The bundled REPL-Tools and plugins are discovered from the installed prefix
relative to the binary. `AUTOMATA_BUNDLED_TOOLS` and
`AUTOMATA_BUNDLED_PLUGINS` override those roots when needed.

Add the entry printed by the installer to your shell profile:

```sh
export AUTOMATA_PYTHON_PATH="<prefix>/lib/automata/python"
export PATH="<prefix>/bin:$PATH"
```

The installer prints a PATH entry containing a Python 3.14 directory when the
host's `python3` is older. `--verify` covers the binaries, runtime,
REPL-Tools, plugins and the manifest; `--uninstall` removes only files the
manifest lists. If Go was unavailable during install, the installer warns that
bundled Go plugins were skipped; rerun with Go on PATH to install them.

## Global configuration directory

Global user config lives under:

```text
$XDG_CONFIG_HOME/automata/          # when XDG_CONFIG_HOME is absolute
~/.config/automata/                 # otherwise
```

This same directory already holds global settings (`*.toml`), credentials
(`credentials.toml`), trust decisions (`trust.toml`), skills and theme assets.
Extension declarations use the same root:

```text
$XDG_CONFIG_HOME/automata/repl-tools/<name>/tool.toml   # Python REPL-Tool + .py files
$XDG_CONFIG_HOME/automata/plugins/<name>/plugin.toml    # Go plugin manifest + executable
$XDG_CONFIG_HOME/automata/repl-mcp.toml                 # MCP servers
$XDG_CONFIG_HOME/automata/skills/<name>/SKILL.md        # Agent Skill
```

Workspace and parent layers use `.automata/` under each directory instead.

## Add a Python REPL-Tool

Create a directory in the layer you want, with the manifest and real Python
source together:

```text
.automata/repl-tools/git-review/
  tool.toml
  git_review.py
```

```toml
[package]
name = "git-review"
namespace = "git_review"
version = "0.1.0"
description = "Review commit ranges with typed helpers."

[tools.review_range]
entry = "git_review:review_range"
description = "Review commits between two refs."

[permissions]
filesystem = ["read:."]
network = false
subprocess = true
```

```python
def review_range(from_ref: str, to_ref: str = "HEAD") -> dict[str, object]:
    """Return a small review summary between two refs."""
    return {"from": from_ref, "to": to_ref}
```

Then a terminal cell calls `automata.git_review.review_range(from_ref="HEAD~1")`.
Validate the manifest and see its origin/shadowing:

```sh
automata extensions tools validate --root .
automata extensions tools show git-review --root .
```

The package directory can be copied unchanged to a parent
`<parent>/.automata/repl-tools/` or global
`$XDG_CONFIG_HOME/automata/repl-tools/` layer. A workspace package shadows the
same name at a parent or global layer; array/permission declarations are never
widened by a lower layer.

## Add a Go plugin

Keep the Go source in a normal repository directory (for example
`plugins/my-plugin/main.go` and `go.mod`), build the executable, and place it
with its manifest in the chosen layer:

```sh
go build -o /tmp/my-plugin .
mkdir -p .automata/plugins/my-plugin
cp /tmp/my-plugin .automata/plugins/my-plugin/
```

```toml
name = "my-plugin"
version = "0.1.0"
description = "Adds a pane and an observer hook."
entry = "my-plugin"
capabilities = ["ui:pane", "hook:observe"]
```

The executable may alternatively be an absolute path, or the source can live
beside the manifest. List and validate discovered plugins:

```sh
automata extensions plugins validate --root .
automata extensions plugins list --root .
```

Go plugins are not REPL-Tools and never become `automata.*` bindings and `tools` is not bound in cells. The same
`plugin.toml` + executable can be placed under a parent
`.automata/plugins/` directory or under
`$XDG_CONFIG_HOME/automata/plugins/<name>/`.

## Add an MCP server

Declare servers in `repl-mcp.toml` at any layer:

```toml
[servers.notes]
transport = "stdio"
command = "notes-mcp"
args = ["--vault", "notes"]
env = ["HOME"]
tools = ["search"]
```

```sh
automata extensions mcp validate --root .
automata extensions mcp show notes --root .
```

A higher layer overrides a server of the same name from a lower layer; other
server names merge. Credentials are broker keys (`credential = "mcp.docs"`),
never literal tokens, and cleartext HTTP with a credential is refused.

## Trust and review

REPL-Tools, Go plugins and MCP servers are executable/process surfaces. A
project, parent or global declaration is not automatically trusted: review it,
then record the decision with the trust tooling (`automata trust`) before it
runs. Bundled assets ship with the harness; project and user packages pass the
trust gate. Declared permissions are needs intersected with the session
profile, never grants; Landlock and the permission broker remain the boundary.
