# FAQ

## Is Replen public or installable from package registries?

Replen is public pre-1.0. The 65 `replen-base` crates, `replen-cli`,
`replen-tui` and `replen-tui-mcp` are published to crates.io; GUI, Web and
daemon crates are not published. Install from crates.io or from a checkout with
install.sh; see docs/install.md.

## Which surfaces share state?

The CLI, TUI, Web and GUI are clients of the daemon protocol and read/write the
same session event log. See [architecture.md](architecture.md),
[clients.md](clients.md) and [protocol.md](protocol.md).

## Can I use Replen without a provider key?

Yes for local evaluation: the bundled mock provider runs without credentials.
Real providers require credentials in the mode-0600 store, OS keyring or
environment; credential values are never printed by auth list.

## What data leaves my machine?

Telemetry is off by default. Local audit export is redacted and hash-chained;
opt-in OTLP/HTTP export requires explicit configuration and never includes
prompts or secrets. Support bundles are local until you choose to share them.
See [telemetry.md](telemetry.md) and [security.md](security.md).

## What stops a tool or plugin from doing anything?

Permissions, workspace trust and the kernel sandbox enforce boundaries; plugins
receive only declared capabilities and cannot intercept protected authority.
The threat model, residual risks and sandbox support matrix are in
[security/threat-model.md](security/threat-model.md) and
[permissions.md](permissions.md).

## Are sessions reproducible?

Yes. Session logs are canonical and replay is deterministic; the replay command
folds twice and reports the first divergence. See [protocol.md](protocol.md) and
[compatibility.md](compatibility.md).

## What are the current limitations?

- Native Windows sandbox confinement is refused; use Linux Landlock or macOS
  Seatbelt. A host with no enforceable backend does not run unconfined.
- Live provider evaluations, public benchmark runners and independent
  penetration-test sign-off are credential/owner-gated in pre-production.
- Enterprise SSO/SCIM, public registry and public docs site are roadmap work;
  do not infer them from local CLI flags.
- Go plugin examples require the optional Go toolchain; Python REPL-Tools
  require Python 3.14.

## Where do I report a problem?

Use private channels only: see [SECURITY.md](../SECURITY.md) for vulnerabilities
and [SUPPORT.md](../SUPPORT.md) for general support. Include a redacted support
bundle and reproduction steps, never credentials or session contents.
