# Install and extension setup

This page covers installing Replen into a prefix and adding Python
REPL-Tools, Go plugins and MCP servers at workspace, parent-folder or global
scope. For the extension contract itself see [extensions.md](extensions.md).
For Web/GUI parity, accessibility, responsive behavior and desktop packaging
see [clients.md](clients.md).

## Prerequisites

Rust 1.100 or newer, a Python 3.14 `python3` on PATH, and `uv` for the
pinned `dill` dependency. Go is optional: when present, `install.sh`
also builds and installs the bundled Go plugins. Sandbox confinement requires a
supported backend (see [permissions.md](permissions.md)):
Linux Landlock (the locally verified path), macOS Seatbelt via
`/usr/bin/sandbox-exec`, or WSL2 Linux Landlock after the WSL host check.
Native Windows is refused with `sandbox.backend_unavailable`; a host with no
enforceable backend never runs a kernel unconfined.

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
<prefix>/bin/replen-web
<prefix>/bin/replen-tui
<prefix>/bin/replen-tui-mcp
<prefix>/bin/replen-gui
<prefix>/bin/replen-coord
<prefix>/bin/replen-bench
<prefix>/bin/replen-sandbox-exec
<prefix>/bin/replen-update
<prefix>/lib/replen/python/replen_runtime/**
<prefix>/lib/replen/python/replen/**
<prefix>/lib/replen/repl-tools/todo/tool.toml
<prefix>/lib/replen/repl-tools/workspace/tool.toml
<prefix>/lib/replen/repl-tools/git/tool.toml
<prefix>/lib/replen/plugins/replen-ui/plugin.toml
<prefix>/lib/replen/plugins/replen-ui/replen-plugin-ui-panels
<prefix>/lib/replen/plugins/replen-todo/plugin.toml
<prefix>/lib/replen/plugins/replen-todo/replen-plugin-todo
<prefix>/lib/replen/plugins/replen-goal/plugin.toml
<prefix>/lib/replen/plugins/replen-goal/replen-plugin-goal
<prefix>/lib/replen/licenses/LICENSE-MIT
<prefix>/lib/replen/licenses/LICENSE-APACHE
<prefix>/lib/replen/updater.py
<prefix>/lib/replen/release_common.py
<prefix>/lib/replen/release-version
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
REPL-Tools, plugins, licenses, updater, version marker and the manifest;
`--uninstall` removes only files the manifest lists and updater state. If Go was unavailable during install, the installer warns that
bundled Go plugins were skipped; rerun with Go on PATH to install them.

## Install and update from a signed release

A production install can start from the signed release directory produced by
`.github/workflows/release.yml` instead of building from source. The
directory carries per-target deterministic archives, CycloneDX SBOMs, in-toto
SLSA provenance, `release.json`, `SHA256SUMS`, an Ed25519
`SHA256SUMS.sig` signature, and an optional Debian package on Linux.
Public publication and package-registry uploads stay disabled while the
repositories are private; dry-run builds are the only pre-production output.

Verify a release directory against the owner-pinned public key (never a key
fetched from the same unsigned location):

```sh
python3 packaging/verify_release.py --release-dir dist \
  --public-key /secure/replen-release-pub.pem --require-target linux-x86_64
```

The verifier checks the signature and key id, every checksum, each SBOM and
provenance subject/tag/target, and refuses unsigned extra files. Local dry-run
evidence adds `--allow-dry-run` and passes the emitted
`dist/release-pubkey.pem`.


One-line bootstrap against a signed release channel (or a local release directory):

```sh
curl -fsSL https://raw.githubusercontent.com/replen-harness/replen-base/main/packaging/bootstrap-release.sh \
  | bash -s -- --base-url https://releases.example/replen/v0.2.1 \
      --public-key /secure/replen-release-pub.pem --prefix ~/.local
```

Install from the signed release into a fresh prefix with the shell installer:

```sh
./packaging/install-release.sh --release-dir dist \
  --public-key /secure/replen-release-pub.pem --prefix /tmp/replen-prefix
```

The installed prefix includes the nine binaries,
`bin/replen-update`, licenses, the Python runtime and bundled
REPL-Tools/Go plugins when available, `lib/replen/release-version`,
and the hash manifest. `replen-update` implements the signed update
channel: version check, fresh mode-0700 staging (HTTPS only for remote
channels), signature/checksum/SBOM/provenance verification, per-file atomic
replacement of manifest-owned files with a backup, and rollback. It never
reuses an untrusted download cache and leaves unrelated files in a shared prefix
intact.

```sh
# compare installed and channel versions
/tmp/replen-prefix/bin/replen-update check --release-dir dist \
  --public-key /secure/replen-release-pub.pem --json
# install a newer signed release and roll back if needed
/tmp/replen-prefix/bin/replen-update update --release-dir dist \
  --public-key /secure/replen-release-pub.pem
/tmp/replen-prefix/bin/replen-update rollback
/tmp/replen-prefix/bin/replen-update status --json
```

Before rollback, `replen update` on its own only reports the installed
version, rollback guidance and an opt-in feed check; the stored
`share/replen/updater/rollback/previous/` snapshot is what
`replen-update rollback` restores. On Linux the release directory
also carries `replen_<version>_<arch>.deb` for `dpkg -i`; publishing
that package to an apt repository remains owner-gated with public releases.

## Remote access over authenticated TLS

The default remains the loopback Unix socket (or an SSH tunnel to it). Remote
TLS is opt-in; every remote client must present a bearer token (or exchange a
one-time pairing code) in `hello.auth`. Create a certificate/key pair and
configure the listener under the workspace state directory:

```sh
replen remote configure --root ~/project \
  --bind 127.0.0.1:8788 --cert /path/cert.pem --key /path/key.pem
replen remote issue --root ~/project laptop --scope read --scope write
replen remote pair --root ~/project browser --scope read
replen remote list --root ~/project
replen remote rotate --root ~/project <token-id> --scope read
replen remote revoke --root ~/project <token-id>
replen remote disable --root ~/project
```

A non-loopback bind such as `0.0.0.0:8788` is refused unless
`--allow-remote` (`allow_remote = true`) is passed; TLS files are always
required. Tokens are printed once, stored as hashes at mode 0600, and audited
under `<state_dir>/remote/audit.log` without their values. See
[security.md](security.md) for the threat model and scope rules.

The default remote workflow is an SSH tunnel to the loopback Unix socket; no
TCP listener is opened. For example, forward the daemon socket and point the
local client at the forwarded path:

```sh
ssh -N -L "$HOME/.replen/run/replen.sock:/home/alice/.replen/run/replen.sock" \
  alice@workspace-host
```

Use the explicit TLS listener when SSH tunneling is unavailable. In both modes
a client that loses its connection reconnects with the last event cursor it
saw (`subscribe.from`) and receives only the gap, with no duplicate delivery.
The web client also reconciles with `GET /api/state` after offline recovery.

## Session archives and read-only shares

Sessions can be exported and imported as versioned, sealed archives. Redaction
is on by default and attachment bytes are opt-in; integrity is always checked
before an import creates a fresh session directory:

```sh
replen session export --root ~/project --session <session-id> \
  --out /tmp/session.archive --passphrase-file /secure/passphrase \
  --sign-key-file /secure/ed25519-seed.hex
replen session inspect --in /tmp/session.archive \
  --passphrase-file /secure/passphrase --public-key-file /secure/public.b64
replen session import --root ~/other --in /tmp/session.archive \
  --passphrase-file /secure/passphrase --public-key-file /secure/public.b64
```

An encrypted archive needs the passphrase; a signed archive fails closed on a
wrong public key. Imports refuse an existing session directory and verify each
archived attachment digest and length.

Read-only shares are expiring web views created from a live session with
`share_create`, listed with `share_list` and revoked immediately with
`share_revoke`. Each share URL (`/share/<token>`) is GET-only, redacts secrets
by default, shows pending permission state without approval/execute controls,
and returns 410 after revocation or expiry. View, refusal, create and revoke
events are appended to `.replen/state/share-audit.log` without token values.

## Quickstart: install to first run

After installing into a prefix and putting it on PATH:

```sh
replen --version
replen init --root ~/project
cd ~/project && git init -q
# optional credential; the value is read from stdin or an env variable, never argv
replen auth set mock --from-env MOCK_KEY
replen doctor --root ~/project --json
replen run "say hi" --provider mock --root ~/project
```

`init` creates the workspace layer, vault layout and prints the next optional
commands. `doctor` reports workspace, config, credentials (presence only,
never values), kernel, sandbox, uv, daemon socket, configured providers, plugin
manifests, MCP servers, disk and language-server checks; `--json` emits one
object per line. A missing optional tool is a warning; an actionable error is a
failure with the command that fixes it.

The TUI opens a provider-connect wizard and the web surface exposes the same
`provider_connect` action: pick or add a provider, enter the key without it
being echoed, discover its models, then use the selected model for the first
prompt. Credentials are stored in the 0600 credential store or OS keyring, never
in a workspace file.

To create a redacted diagnostic bundle for a support request:

```sh
replen support --root ~/project --out /tmp/replen-support
```

The bundle contains the version, OS/arch, environment variable names and
presence (never values), doctor JSON findings and session log paths; credential
values and secret-shaped tokens are redacted. `replen update` prints version and
rollback guidance and never downloads automatically; `replen update
--check` is opt-in and fetches only the https JSON feed named by
`REPLEN_UPDATE_FEED` (`{version, url, notes}`).

## Global configuration directory

Global user config lives under:

```text
~/.replen/                        # canonical global layer (REPLEN_HOME overrides)
```

This same directory already holds global settings (`*.toml`), credentials
(`credentials.toml`), trust decisions (`trust.toml`), skills and theme assets.
Pre-existing `$XDG_CONFIG_HOME/replen` (or `~/.config/replen`) content is
read as a deprecated lower-precedence fallback with a warning;
`replen config migrate --legacy-global` moves its config files into
`~/.replen` with backups. Extension declarations use the same root:

```text
~/.replen/tools/<name>/tool.toml                # Python REPL-Tool + .py files
~/.replen/plugins/<name>/plugin.toml            # Go plugin manifest + executable
~/.replen/config.toml [mcp.servers.*]           # MCP servers (legacy repl-mcp.toml fallback)
~/.replen/skills/<name>/SKILL.md                # Agent Skill
```

Workspace and parent layers use `.replen/` under each directory instead.

## Add a Python REPL-Tool

Create a directory in the layer you want, with the manifest and real Python
source together:

```text
.replen/tools/git-review/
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
`<parent>/.replen/tools/` or global
`~/.replen/tools/` layer (legacy `.replen/repl-tools/` is read as a fallback
with a warning). A workspace package shadows the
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

Go plugins are not REPL-Tools and never become `replen.*` bindings (the retired `tools.*` namespace returns `tool.removed`). The same
`plugin.toml` + executable can be placed under a parent
`.replen/plugins/` directory or under
`~/.replen/plugins/<name>/`.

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

## Headless automation and CI

`replen run` is the no-TTY automation surface. The command prints only its
chosen output on stdout and diagnostics on stderr; combine it with CI step
outputs and scripted checks:

```sh
# One result object for a script or CI step.
replen run "fix the failing test" --provider mock --root ~/project \
  --output json > result.json
jq -e '.ok and .exit_code == 0' result.json
jq -r '.text' result.json
jq -r '.artifacts.event_log' result.json

# Stream versioned events (one JSON object per line) for step logs.
replen run "list the files" --provider mock --root ~/project \
  --output stream-json | tee events.jsonl
jq -c 'select(.type == "tool.finished" or .type == "result")' events.jsonl

# Resume a session, fork it, or continue the newest session in the workspace.
replen run "add the missing case" --provider mock --resume headless
replen run "try the other approach" --provider mock \
  --fork headless --session experiment
replen run "continue where we stopped" --provider mock --continue

# Attach context (text files are embedded; images become data URLs).
replen run "review this" --provider mock \
  --attach notes.md --attach screenshot.png --output json

# Bound an automated run: turns, wall clock, weighted tokens, tool calls and
# cancellation all stop with a typed stop code (exit 1).
replen run "audit the tree" --provider mock \
  --max-time 60000 --max-tokens 200000 --max-tool-calls 12 --turns 6

# Select policy explicitly. Fail-closed ask is the default; a configured
# approver and explicit profiles are opt-in per invocation.
replen run "read only" --provider mock --permission-profile read-only
replen run "write the fix" --provider mock --permission-profile workspace-write
replen run "needs approval" --provider mock --approver deny

# Point at an explicit config layer or working directory.
replen run "run here" --provider mock --config /etc/replen --cwd ~/project
```

The exit code matrix is `0` (clean answer and successful calls), `1` (limit,
cancel, budget stop, failed tool call, stopped workflow or no answer) and `2`
(usage/config/trust refusal, provider admission, lock/kernel, workflow start,
or a pre-spend permission refusal). JSON output schemas are
`replen.run.result.v1` and `replen.run.event.v1` (both version 1); the
full field, event and session-mode contract is in
[protocol.md](protocol.md#headless-cli-contract-output-sessions-policy-and-guards).

In GitHub Actions, a minimal gated step without a TTY is:

```yaml
- name: Replen check
  env:
    REPLEN_PROVIDER_KEY: ${{ secrets.REPLEN_PROVIDER_KEY }}
  run: |
    replen run "review this branch" --provider mock --root . \
      --output json --max-time 300000 --max-tokens 2000000 > replen-result.json
    jq -e '.ok and .exit_code == 0' replen-result.json
```

Response bodies are retained for the newest three runs and cell artifacts for
the kernel retention window; the event log is append-only. The result's
`artifacts` object names the session directory, event log, `out/`, `http/` and
kernel stderr log for upload or debugging. Streamed text, tool summaries and
persisted conversations are redacted with any resolved credential.
