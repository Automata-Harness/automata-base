# Install and extension setup

This page covers installing Replen into a prefix and adding Python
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
`$REPLEN_PREFIX`, else `~/.local`). The install writes only under the prefix
and cargo's build directory; it never writes a project's `.replen/` or edits
a shell profile.

Typical prefix layout:

```text
<prefix>/bin/replen
<prefix>/bin/replend
<prefix>/bin/replen-tui
<prefix>/bin/replen-gui
<prefix>/bin/replen-coord
<prefix>/bin/replen-sandbox-exec
<prefix>/lib/replen/python/replen_runtime/**
<prefix>/lib/replen/repl-tools/todo/tool.toml
<prefix>/lib/replen/repl-tools/workspace/tool.toml
<prefix>/lib/replen/repl-tools/git/tool.toml
<prefix>/lib/replen/plugins/replen-ui/plugin.toml
<prefix>/lib/replen/plugins/replen-ui/replen-plugin-ui-panels
<prefix>/lib/replen/plugins/replen-todo/plugin.toml
<prefix>/lib/replen/plugins/replen-todo/replen-plugin-todo
<prefix>/lib/replen/plugins/replen-goal/plugin.toml
<prefix>/lib/replen/plugins/replen-goal/replen-plugin-goal
<prefix>/lib/replen/install.sha256
```

The bundled REPL-Tools and plugins are discovered from the installed prefix
relative to the binary. `REPLEN_BUNDLED_TOOLS` and
`REPLEN_BUNDLED_PLUGINS` override those roots when needed.

Add the entry printed by the installer to your shell profile:

```sh
export REPLEN_PYTHON_PATH="<prefix>/lib/replen/python"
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
$XDG_CONFIG_HOME/replen/          # when XDG_CONFIG_HOME is absolute
~/.config/replen/                 # otherwise
```

This same directory already holds global settings (`*.toml`), credentials
(`credentials.toml`), trust decisions (`trust.toml`), skills and theme assets.
Extension declarations use the same root:

```text
$XDG_CONFIG_HOME/replen/repl-tools/<name>/tool.toml   # Python REPL-Tool + .py files
$XDG_CONFIG_HOME/replen/plugins/<name>/plugin.toml    # Go plugin manifest + executable
$XDG_CONFIG_HOME/replen/repl-mcp.toml                 # MCP servers
$XDG_CONFIG_HOME/replen/skills/<name>/SKILL.md        # Agent Skill
```

Workspace and parent layers use `.replen/` under each directory instead.

## Add a Python REPL-Tool

Create a directory in the layer you want, with the manifest and real Python
source together:

```text
.replen/repl-tools/git-review/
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

Then a terminal cell calls `replen.git_review.review_range(from_ref="HEAD~1")`.
Validate the manifest and see its origin/shadowing:

```sh
replen extensions tools validate --root .
replen extensions tools show git-review --root .
```

The package directory can be copied unchanged to a parent
`<parent>/.replen/repl-tools/` or global
`$XDG_CONFIG_HOME/replen/repl-tools/` layer. A workspace package shadows the
same name at a parent or global layer; array/permission declarations are never
widened by a lower layer.

## Add a Go plugin

Keep the Go source in a normal repository directory (for example
`plugins/my-plugin/main.go` and `go.mod`), build the executable, and place it
with its manifest in the chosen layer:

```sh
go build -o /tmp/my-plugin .
mkdir -p .replen/plugins/my-plugin
cp /tmp/my-plugin .replen/plugins/my-plugin/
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
replen extensions plugins validate --root .
replen extensions plugins list --root .
```

Go plugins are not REPL-Tools and never become `replen.*` bindings and `tools` is not bound in cells. The same
`plugin.toml` + executable can be placed under a parent
`.replen/plugins/` directory or under
`$XDG_CONFIG_HOME/replen/plugins/<name>/`.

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
replen extensions mcp validate --root .
replen extensions mcp show notes --root .
```

A higher layer overrides a server of the same name from a lower layer; other
server names merge. Credentials are broker keys (`credential = "mcp.docs"`),
never literal tokens, and cleartext HTTP with a credential is refused.

## Trust and review

REPL-Tools, Go plugins and MCP servers are executable/process surfaces. A
project, parent or global declaration is not automatically trusted: review it,
then record the decision with the trust tooling (`replen trust`) before it
runs. Bundled assets ship with the harness; project and user packages pass the
trust gate. Declared permissions are needs intersected with the session
profile, never grants; Landlock and the permission broker remain the boundary.
