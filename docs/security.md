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
